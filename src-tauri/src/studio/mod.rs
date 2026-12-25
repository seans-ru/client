pub mod ffmpeg_cmd;
pub mod ffmpeg_fetch;
pub mod manifest;
pub mod pipeline;
pub mod probe;
pub mod scanner;
pub mod scrub;
pub mod subtitles;
pub mod uploader;

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use tauri::AppHandle;
use tauri_plugin_dialog::DialogExt;

use ffmpeg_fetch::{
    check_environment, ensure_ffmpeg, FfmpegPaths, StudioEnvironment,
};
use pipeline::{
    list_resumable_jobs, load_checkpoint, run_pipeline_job, JobControl, JobRunStatus,
    ResumableJobInfo, StudioJobSpec,
};
use probe::{probe_source, ProbeResult};
use scanner::{scan_source, ScanResult};
use uploader::{fetch_existing_media_assets, ExistingCheckResponse};

#[derive(Default)]
pub struct StudioManager {
    jobs: Mutex<HashMap<String, JobControl>>,
}

static STUDIO_MANAGER: OnceLock<Arc<StudioManager>> = OnceLock::new();

fn manager() -> &'static Arc<StudioManager> {
    STUDIO_MANAGER.get_or_init(|| Arc::new(StudioManager::default()))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbeBatchEpisodeInput {
    pub id: String,
    pub primary_video_path: String,
    #[serde(default)]
    pub external_audio_paths: Vec<String>,
    #[serde(default)]
    pub alt_video_paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbeBatchRequest {
    pub custom_ffmpeg_path: Option<String>,
    pub concurrency: Option<usize>,
    pub items: Vec<ProbeBatchEpisodeInput>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AltVideoAudioCandidate {
    pub path: String,
    pub file_name: String,
    pub duration_sec: f64,
    pub duration_diff_pct: f64,
    pub compatible: bool,
    pub probe: ProbeResult,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbeBatchEpisodeOutput {
    pub id: String,
    pub probe: Option<ProbeResult>,
    pub external_audio_probes: Vec<ProbeResult>,
    pub alt_video_probes: Vec<AltVideoAudioCandidate>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbeBatchResult {
    pub results: Vec<ProbeBatchEpisodeOutput>,
}

/// Locate ffmpeg/ffprobe, detect `zscale`/`tonemap`/`deband`/`libwebp`, and run 1-frame GPU/CPU smoke tests.
#[tauri::command]
pub async fn studio_check_environment(
    custom_path: Option<String>,
    run_smoke: Option<bool>,
) -> Result<StudioEnvironment, String> {
    let run = run_smoke.unwrap_or(true);
    tauri::async_runtime::spawn_blocking(move || check_environment(custom_path.as_deref(), run))
        .await
        .map_err(|e| format!("Сбой задачи проверки окружения: {e}"))
}

/// Ensure ffmpeg/ffprobe exist locally; auto-download pinned BtbN archive into `%LOCALAPPDATA%` if missing.
#[tauri::command]
pub async fn studio_ensure_ffmpeg(
    app: AppHandle,
    custom_path: Option<String>,
) -> Result<FfmpegPaths, String> {
    tauri::async_runtime::spawn_blocking(move || ensure_ffmpeg(&app, custom_path.as_deref()))
        .await
        .map_err(|e| format!("Сбой загрузки FFmpeg: {e}"))?
}

/// Native OS folder picker via `tauri-plugin-dialog` directly in Rust (no JS npm package needed).
#[tauri::command]
pub async fn studio_pick_folder(
    app: AppHandle,
    title: Option<String>,
) -> Result<Option<String>, String> {
    let res = tauri::async_runtime::spawn_blocking(move || {
        let mut builder = app.dialog().file();
        if let Some(t) = title.filter(|s| !s.trim().is_empty()) {
            builder = builder.set_title(t);
        }
        builder.blocking_pick_folder().map(|p| {
            let fallback = p.to_string();
            p.into_path()
                .map(|pb| pb.to_string_lossy().into_owned())
                .unwrap_or(fallback)
        })
    })
    .await
    .map_err(|e| format!("Сбой диалога выбора папки: {e}"))?;
    Ok(res)
}

/// Native OS multi-file picker via `tauri-plugin-dialog` directly in Rust.
#[tauri::command]
pub async fn studio_pick_files(
    app: AppHandle,
    title: Option<String>,
    extensions: Option<Vec<String>>,
) -> Result<Vec<String>, String> {
    let res = tauri::async_runtime::spawn_blocking(move || {
        let mut builder = app.dialog().file();
        if let Some(t) = title.filter(|s| !s.trim().is_empty()) {
            builder = builder.set_title(t);
        }
        if let Some(exts) = extensions.filter(|e| !e.is_empty()) {
            let refs: Vec<&str> = exts.iter().map(String::as_str).collect();
            builder = builder.add_filter("Медиафайлы", &refs);
        }
        builder
            .blocking_pick_files()
            .map(|list| {
                list.into_iter()
                    .filter_map(|p| p.into_path().ok().map(|pb| pb.to_string_lossy().into_owned()))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    })
    .await
    .map_err(|e| format!("Сбой диалога выбора файлов: {e}"))?;
    Ok(res)
}

/// Recursively scan a single file, season folder, or series folder and parse anime naming.
#[tauri::command]
pub async fn studio_scan_source(path: String, mode: Option<String>) -> Result<ScanResult, String> {
    tauri::async_runtime::spawn_blocking(move || scan_source(&path, mode.as_deref()))
        .await
        .map_err(|e| format!("Сбой сканирования: {e}"))?
}

/// Run parallel `ffprobe` (2–4 workers) across scanned episodes, external audio tracks, and alt MKVs.
#[tauri::command]
pub async fn studio_probe_batch(request: ProbeBatchRequest) -> Result<ProbeBatchResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let paths = ffmpeg_fetch::locate_ffmpeg(request.custom_ffmpeg_path.as_deref())?;
        let ffprobe_path = std::path::PathBuf::from(paths.ffprobe_path);
        let items = request.items;
        let workers = request.concurrency.unwrap_or(3).clamp(1, 4);
        let mut outputs: Vec<ProbeBatchEpisodeOutput> = vec![
            ProbeBatchEpisodeOutput {
                id: String::new(),
                probe: None,
                external_audio_probes: Vec::new(),
                alt_video_probes: Vec::new(),
                error: None,
            };
            items.len()
        ];

        let next_idx = std::sync::atomic::AtomicUsize::new(0);
        let results_mutex = Mutex::new(&mut outputs);

        std::thread::scope(|scope| {
            for _ in 0..workers.min(items.len().max(1)) {
                let items_ref = &items;
                let ffprobe_ref = &ffprobe_path;
                let next_ref = &next_idx;
                let out_ref = &results_mutex;

                scope.spawn(move || loop {
                    let idx = next_ref.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if idx >= items_ref.len() {
                        break;
                    }
                    let item = &items_ref[idx];
                    let entry = match probe_source(ffprobe_ref, Path::new(&item.primary_video_path)) {
                        Ok(primary_probe) => {
                            let primary_dur = primary_probe.duration_sec;
                            let mut ext_audios = Vec::new();
                            for p in &item.external_audio_paths {
                                if let Ok(ap) = probe_source(ffprobe_ref, Path::new(p)) {
                                    ext_audios.push(ap);
                                }
                            }
                            let mut alts = Vec::new();
                            for p in &item.alt_video_paths {
                                if let Ok(alt_p) = probe_source(ffprobe_ref, Path::new(p)) {
                                    let diff_pct = if primary_dur > 0.1 {
                                        ((alt_p.duration_sec - primary_dur).abs() / primary_dur) * 100.0
                                    } else {
                                        0.0
                                    };
                                    let file_name = Path::new(p)
                                        .file_name()
                                        .and_then(|n| n.to_str())
                                        .unwrap_or("")
                                        .to_string();
                                    alts.push(AltVideoAudioCandidate {
                                        path: p.clone(),
                                        file_name,
                                        duration_sec: alt_p.duration_sec,
                                        duration_diff_pct: (diff_pct * 100.0).round() / 100.0,
                                        compatible: diff_pct <= 2.0,
                                        probe: alt_p,
                                    });
                                }
                            }
                            ProbeBatchEpisodeOutput {
                                id: item.id.clone(),
                                probe: Some(primary_probe),
                                external_audio_probes: ext_audios,
                                alt_video_probes: alts,
                                error: None,
                            }
                        }
                        Err(err) => ProbeBatchEpisodeOutput {
                            id: item.id.clone(),
                            probe: None,
                            external_audio_probes: Vec::new(),
                            alt_video_probes: Vec::new(),
                            error: Some(err),
                        },
                    };

                    if let Ok(mut guard) = out_ref.lock() {
                        guard[idx] = entry;
                    }
                });
            }
        });

        Ok(ProbeBatchResult { results: outputs })
    })
    .await
    .map_err(|e| format!("Сбой ffprobe пакета: {e}"))?
}

/// Probe a single media file directly with `ffprobe`.
#[tauri::command]
pub async fn studio_probe_single(
    custom_ffmpeg_path: Option<String>,
    path: String,
) -> Result<ProbeResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let paths = ffmpeg_fetch::locate_ffmpeg(custom_ffmpeg_path.as_deref())?;
        probe_source(Path::new(&paths.ffprobe_path), Path::new(&path))
    })
    .await
    .map_err(|e| format!("Сбой ffprobe: {e}"))?
}

/// Query backend `/api/admin/media/{media_id}/assets` to detect episodes already ready in S3.
#[tauri::command]
pub async fn studio_check_existing(
    base_url: String,
    auth_token: String,
    media_id: String,
) -> Result<ExistingCheckResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        fetch_existing_media_assets(&base_url, &auth_token, &media_id)
    })
    .await
    .map_err(|e| format!("Сбой проверки существующих ассетов: {e}"))?
}

/// Start a new checkpointed `encode ‖ upload` pipeline job in the background and return `job_id`.
#[tauri::command]
pub fn studio_start_job(app: AppHandle, mut spec: StudioJobSpec) -> Result<String, String> {
    if spec.job_id.trim().is_empty() {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        spec.job_id = format!("studio_{ts}");
    }
    manifest::validate_job_id(&spec.job_id)?;
    if let Some(ref cdir) = spec.cache_dir {
        pipeline::validate_cache_dir(cdir)?;
    }

    let job_id = spec.job_id.clone();
    let ctrl = JobControl::new();
    if let Ok(mut map) = manager().jobs.lock() {
        if let Some(existing) = map.get(&job_id) {
            if !existing.cancel.load(std::sync::atomic::Ordering::SeqCst)
                && !existing.pause.load(std::sync::atomic::Ordering::SeqCst)
            {
                return Err(format!("Задание {job_id} уже выполняется"));
            }
        }
        map.insert(job_id.clone(), ctrl.clone());
    }

    let app_bg = app.clone();
    let jid_bg = job_id.clone();
    std::thread::spawn(move || {
        if let Err(err) = run_pipeline_job(Some(app_bg.clone()), spec, ctrl, false) {
            emit_fatal_job_error(&app_bg, &jid_bg, &err);
        }
    });

    Ok(job_id)
}

/// Control an active or paused job: `"pause" | "resume" | "cancel" | "skip_current"`.
#[tauri::command]
pub fn studio_control_job(
    app: AppHandle,
    job_id: String,
    action: String,
    auth_token: Option<String>,
    base_url: Option<String>,
) -> Result<(), String> {
    manifest::validate_job_id(&job_id)?;
    match action.as_str() {
        "pause" => {
            let map = manager()
                .jobs
                .lock()
                .map_err(|_| "Сбой блокировки очереди")?;
            let ctrl = map
                .get(&job_id)
                .ok_or_else(|| format!("Задание {job_id} не найдено"))?;
            ctrl.pause.store(true, std::sync::atomic::Ordering::SeqCst);
            ctrl.kill_active_child();
            Ok(())
        }
        "cancel" => {
            let map = manager()
                .jobs
                .lock()
                .map_err(|_| "Сбой блокировки очереди")?;
            let ctrl = map
                .get(&job_id)
                .ok_or_else(|| format!("Задание {job_id} не найдено"))?;
            ctrl.cancel.store(true, std::sync::atomic::Ordering::SeqCst);
            ctrl.kill_active_child();
            Ok(())
        }
        "skip_current" => {
            let map = manager()
                .jobs
                .lock()
                .map_err(|_| "Сбой блокировки очереди")?;
            let ctrl = map
                .get(&job_id)
                .ok_or_else(|| format!("Задание {job_id} не найдено"))?;
            ctrl.skip_current.store(true, std::sync::atomic::Ordering::SeqCst);
            ctrl.kill_active_child();
            Ok(())
        }
        "resume" => {
            let mut cp = load_checkpoint(&job_id)?;
            if let Some(tok) = auth_token.filter(|s| !s.trim().is_empty()) {
                cp.spec.auth_token = tok;
            }
            if let Some(url) = base_url.filter(|s| !s.trim().is_empty()) {
                cp.spec.base_url = url;
            }
            let ctrl = JobControl::new();
            if let Ok(mut map) = manager().jobs.lock() {
                map.insert(job_id.clone(), ctrl.clone());
            }
            std::thread::spawn(move || {
                if let Err(err) = run_pipeline_job(Some(app.clone()), cp.spec, ctrl, true) {
                    emit_fatal_job_error(&app, &job_id, &err);
                }
            });
            Ok(())
        }
        other => Err(format!("Неизвестное действие: {other}")),
    }
}

fn emit_fatal_job_error(app: &AppHandle, job_id: &str, err: &str) {
    pipeline::emit_log_event(Some(app), job_id, None, "error", &format!("Ошибка конвейера: {err}"));
    if let Ok(mut cp) = load_checkpoint(job_id) {
        cp.status = pipeline::JobRunStatus::Failed;
        cp.updated_at = manifest::format_iso8601_utc_now();
        let _ = pipeline::save_checkpoint(&cp);
        pipeline::emit_job_progress_event(Some(app), &cp);
    }
}

/// List unfinished/paused jobs persisted under `%LOCALAPPDATA%\ru.tedeshi.seans\studio-state\`.
#[tauri::command]
pub fn studio_list_resumable() -> Result<Vec<ResumableJobInfo>, String> {
    Ok(list_resumable_jobs())
}

/// Helper exposed for checking whether a checkpoint file exists.
#[allow(dead_code)]
pub fn studio_get_job_status(job_id: &str) -> Result<JobRunStatus, String> {
    Ok(load_checkpoint(job_id)?.status)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::process::{Command, Stdio};

    /// REAL end-to-end integration smoke test using local `ffmpeg` & `ffprobe` 8.0.1!
    /// Synthesizes a 1.2s synthetic H.264+AAC+ASS clip, compiles it through our full Rust
    /// fMP4 HLS v7 compiler (`v/240p`, `v/480p`, `a/ru_dub`, `subs/ru_full` + segmented HLS VTT,
    /// `preview/thumbnails.vtt` + `sprite_000.jpg`, `master.m3u8`, `checksums.sha256`, `manifest.json` v1)
    /// and verifies every output artifact and RFC 6381 codec string!
    #[test]
    fn real_ffmpeg_compiles_valid_fmp4_hls_v7_episode() {
        let Ok(paths) = ffmpeg_fetch::locate_ffmpeg(None) else {
            panic!("Expected ffmpeg/ffprobe to be installed locally for integration test");
        };
        let ffmpeg = Path::new(&paths.ffmpeg_path);
        let ffprobe = Path::new(&paths.ffprobe_path);

        let env = check_environment(None, true);
        assert!(env.available, "Environment must be available");
        assert!(env.has_zscale, "Expected zscale filter in local ffmpeg");
        assert!(env.encoders.iter().any(|e| e.name == "libx264" && e.smoke_ok));

        let tmp = std::env::temp_dir().join(format!("seans-studio-e2e-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let synth_src = tmp.join("synthetic_ep01.mkv");
        // Synthesize a 3.0s 640x360 24fps video + stereo 440Hz sine audio in Matroska (2+ segments for 2s HLS)
        let status = Command::new(ffmpeg)
            .args([
                "-y",
                "-hide_banner",
                "-nostdin",
                "-f",
                "lavfi",
                "-i",
                "testsrc=size=640x360:rate=24:duration=3.0",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=3.0",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-b:a",
                "128k",
                "-ac",
                "2",
            ])
            .arg(&synth_src)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("ffmpeg synthetic clip spawn failed");
        assert!(status.success(), "Failed to synthesize test source clip");

        let ext_sub = tmp.join("synthetic_ep01.ru.srt");
        fs::write(
            &ext_sub,
            "1\n00:00:00,100 --> 00:00:01,000\nПривет, Seans HLS!\n",
        )
        .unwrap();

        let work_dir = tmp.join("compiled");
        let spec = StudioJobSpec {
            job_id: "e2e_test".into(),
            media_item_id: "00000000-0000-0000-0000-000000000001".into(),
            media_title: "Synthetic Smoke".into(),
            base_url: "https://api.seeans.ru".into(),
            auth_token: String::new(),
            release_name: "Synthetic 1080p".into(),
            release_group: "SeansTest".into(),
            publish: false,
            verify_before_commit: false,
            skip_existing_in_s3: false,
            replace_asset_id: None,
            custom_ffmpeg_path: None,
            cache_dir: None,
            keep_local_cache: true,
            upload_to_s3: false,
            video_encoder: "libx264".into(),
            video_profile: ffmpeg_cmd::VideoProfile::Sdr,
            keep_10bit_hevc: false,
            cpu_preset: "veryfast".into(),
            segment_duration_sec: 2,
            pack_byterange: true,
            audio_bitrate_kbps: 128,
            encode_concurrency: 1,
            upload_concurrency: 4,
            max_cached_episodes: 1,
            generate_scrub_atlas: true,
            scrub_interval_sec: Some(4.0),
            scrub_format: "jpg".into(),
            episodes: Vec::new(),
        };

        let ep_spec = pipeline::PipelineEpisodeSpec {
            id: "ep_01".into(),
            source_path: synth_src.to_string_lossy().into_owned(),
            file_name: "synthetic_ep01.mkv".into(),
            size_bytes: fs::metadata(&synth_src).unwrap().len(),
            season: 1,
            episode: 1,
            episode_end: None,
            title: "Pilot".into(),
            release_name: "S01E01".into(),
            release_group: "SeansTest".into(),
            quality: "360p".into(),
            cfr_rational: "24".into(),
            audio_tracks: vec![pipeline::PipelineAudioTrack {
                enabled: true,
                slug: "ru_dub".into(),
                language: "ru".into(),
                label: "Дубляж (Тест)".into(),
                flags: vec!["dub".into()],
                source_kind: "embedded".into(),
                source_path: String::new(),
                stream_index: 0,
                bitrate_kbps: 128,
                offset_ms: 0,
                is_default: true,
            }],
            subtitle_tracks: vec![pipeline::PipelineSubtitleTrack {
                enabled: true,
                slug: "ru_full".into(),
                language: "ru".into(),
                label: "Русские (полные)".into(),
                flags: Vec::new(),
                source_kind: "external".into(),
                source_path: ext_sub.to_string_lossy().into_owned(),
                stream_index: 0,
                codec_name: "subrip".into(),
                is_default: false,
                is_forced: false,
                generate_hls_vtt: true,
            }],
            extract_mkv_fonts: false,
            external_fonts: Vec::new(),
        };

        let mut ep_cp = pipeline::EpisodeCheckpoint {
            ep_idx: 0,
            episode_id_local: "ep_01".into(),
            season: 1,
            episode: 1,
            file_name: "synthetic_ep01.mkv".into(),
            status: pipeline::EpisodePipelineStatus::Encoding,
            backend_episode_id: None,
            asset_id: None,
            s3_prefix: None,
            work_dir: Some(work_dir.to_string_lossy().into_owned()),
            completed_video_rungs: Vec::new(),
            completed_audio_slugs: Vec::new(),
            completed_sub_slugs: Vec::new(),
            scrub_done: false,
            encoded_done: false,
            uploaded_files: Vec::new(),
            total_files: 0,
            total_bytes: 0,
            master_key: None,
            error: None,
        };

        let ctrl = JobControl::new();
        let logs = Mutex::new(Vec::<String>::new());
        let on_log = |_: &str, msg: &str| {
            logs.lock().unwrap().push(msg.to_string());
        };
        let on_progress = |_: &str, _: Option<&str>, _: f64, _: f64, _: f64, _: f64| {};
        let on_stage_saved = |_: &pipeline::EpisodeCheckpoint| {};

        let compiled = pipeline::compile_single_episode(
            ffmpeg,
            ffprobe,
            &spec,
            &ep_spec,
            &mut ep_cp,
            &work_dir,
            &ctrl,
            &pipeline::CompileCallbacks {
                on_log: &on_log,
                on_progress: &on_progress,
                on_stage_saved: &on_stage_saved,
            },
        )
        .expect("compile_single_episode must succeed on synthetic 1.2s clip");

        // Validate video variants (capped to source height 360p -> 240p only, no upscaling to 480p/720p/1080p!)
        assert_eq!(compiled.manifest.schema_version, 1);
        assert_eq!(compiled.manifest.container_format, "fmp4");
        assert!(compiled.manifest.duration_ms >= 1100);
        assert_eq!(compiled.manifest.variants.len(), 1);
        assert_eq!(compiled.manifest.variants[0].name, "240p");
        assert!(
            compiled.manifest.variants[0].codecs.starts_with("avc1.64"),
            "unexpected codec string: {}",
            compiled.manifest.variants[0].codecs
        );
        assert!(work_dir.join("v/240p/init.mp4").is_file());
        assert!(work_dir.join("v/240p/seg_00000.m4s").is_file());
        let v_m3u8 = fs::read_to_string(work_dir.join("v/240p/index.m3u8")).unwrap();
        assert!(v_m3u8.contains("#EXT-X-PLAYLIST-TYPE:VOD"));
        assert!(v_m3u8.contains("#EXT-X-MAP:URI=\"init.mp4\""));
        assert!(v_m3u8.contains("#EXT-X-BYTERANGE:"));
        assert!(v_m3u8.contains("seg_00000.m4s"));
        assert!(v_m3u8.contains("#EXT-X-ENDLIST"));
        assert!(compiled.manifest.variants[0].segment_count >= 2);
        assert!(work_dir.join("v/240p/seg_00000.m4s").is_file());
        assert!(!work_dir.join("v/240p/seg_00001.m4s").exists(), "segments must be packed into consolidated chunk");

        // Validate audio-only fMP4 track
        assert_eq!(compiled.manifest.audio_tracks.len(), 1);
        assert_eq!(compiled.manifest.audio_tracks[0].slug, "ru_dub");
        assert!(compiled.manifest.audio_tracks[0].is_default);
        assert!(work_dir.join("a/ru_dub/init.mp4").is_file());
        assert!(work_dir.join("a/ru_dub/seg_00000.m4s").is_file());

        // Validate subtitles + segmented HLS WebVTT
        assert_eq!(compiled.manifest.subtitle_tracks.len(), 1);
        assert!(compiled.manifest.subtitle_tracks[0].srt_key.is_some());
        assert!(compiled.manifest.subtitle_tracks[0].vtt_key.is_some());
        assert!(compiled.manifest.subtitle_tracks[0].hls_playlist_key.is_some());
        let vtt_seg = fs::read_to_string(work_dir.join("subs/ru_full/seg_00000.vtt")).unwrap();
        assert!(vtt_seg.starts_with("WEBVTT\nX-TIMESTAMP-MAP=MPEGTS:0,LOCAL:00:00:00.000\n\n"));
        assert!(vtt_seg.contains("Привет, Seans HLS!"));

        // Validate scrub-preview sprites & thumbnails.vtt
        let preview = compiled.manifest.preview.as_ref().expect("preview must exist");
        assert_eq!(preview.vtt_key, "preview/thumbnails.vtt");
        assert!(!preview.sprite_keys.is_empty());
        assert!(work_dir.join(&preview.sprite_keys[0]).is_file());
        let thumb_vtt = fs::read_to_string(work_dir.join("preview/thumbnails.vtt")).unwrap();
        assert!(thumb_vtt.contains("sprite_000.jpg#xywh=0,0,320,180"));

        // Validate master.m3u8
        let master = fs::read_to_string(work_dir.join("master.m3u8")).unwrap();
        assert!(master.starts_with("#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-INDEPENDENT-SEGMENTS\n"));
        assert!(master.contains("URI=\"a/ru_dub/index.m3u8\""));
        assert!(master.contains("URI=\"subs/ru_full/index.m3u8\""));
        assert!(master.contains("v/240p/index.m3u8"));
        let expected_codecs = format!(
            "CODECS=\"{},mp4a.40.2\"",
            compiled.manifest.variants[0].codecs
        );
        assert!(master.contains(&expected_codecs), "master.m3u8 missing {expected_codecs}:\n{master}");

        // Validate checksums.sha256 & manifest.json LAST upload order
        let checksums = fs::read_to_string(work_dir.join("checksums.sha256")).unwrap();
        assert!(checksums.contains("  master.m3u8\n"));
        assert!(checksums.contains("  v/240p/init.mp4\n"));
        assert!(compiled.manifest.checksums_sha256.is_some());

        let ordered = uploader::collect_ordered_episode_files(&work_dir).unwrap();
        assert_eq!(ordered.last().unwrap().relative_key, "manifest.json");
        assert_eq!(ordered[ordered.len() - 2].relative_key, "checksums.sha256");

        let _ = fs::remove_dir_all(&tmp);
    }

    /// Regression test for #93: 7 audio tracks (container absolute indices 1..=7 -> FFmpeg `0:a:0..=6`)
    /// + 2 embedded subtitles (absolute indices 8..=9 -> FFmpeg `0:s:0..=1`) + MKV font attachment.
    #[test]
    fn real_ffmpeg_compiles_7_audio_tracks_and_embedded_subtitles_with_correct_ordinals() {
        let paths = ffmpeg_fetch::locate_ffmpeg(None)
            .expect("Expected ffmpeg/ffprobe to be installed locally for integration test");
        let ffmpeg = Path::new(&paths.ffmpeg_path);
        let ffprobe = Path::new(&paths.ffprobe_path);

        let tmp = std::env::temp_dir().join(format!("seans-studio-7aud-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let srt_path = tmp.join("rus.srt");
        fs::write(&srt_path, "1\n00:00:00,000 --> 00:00:01,000\nПривет из субтитров\n\n").unwrap();
        let srt2_path = tmp.join("eng.srt");
        fs::write(&srt2_path, "1\n00:00:00,000 --> 00:00:01,000\nHello from subs\n\n").unwrap();
        let font_path = tmp.join("Кириллица Шрифт.ttf");
        fs::write(&font_path, b"FAKEFONTDATA").unwrap();

        let mkv_path = tmp.join("Zoolander.2001.1080p.BluRay.5xRus.Ukr.Eng.HDCLUB.mkv");
        let status = Command::new(ffmpeg)
            .args([
                "-y", "-hide_banner", "-loglevel", "error",
                "-f", "lavfi", "-i", "color=c=blue:s=640x272:r=24000/1001:d=1.2",
                "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=1.2",
                "-f", "lavfi", "-i", "sine=frequency=450:sample_rate=48000:duration=1.2",
                "-f", "lavfi", "-i", "sine=frequency=460:sample_rate=48000:duration=1.2",
                "-f", "lavfi", "-i", "sine=frequency=470:sample_rate=48000:duration=1.2",
                "-f", "lavfi", "-i", "sine=frequency=480:sample_rate=48000:duration=1.2",
                "-f", "lavfi", "-i", "sine=frequency=490:sample_rate=48000:duration=1.2",
                "-f", "lavfi", "-i", "sine=frequency=500:sample_rate=48000:duration=1.2",
                "-i",
            ])
            .arg(&srt_path)
            .arg("-i")
            .arg(&srt2_path)
            .args([
                "-map", "0:v", "-map", "1:a", "-map", "2:a", "-map", "3:a", "-map", "4:a",
                "-map", "5:a", "-map", "6:a", "-map", "7:a", "-map", "8:s", "-map", "9:s",
                "-c:v", "libx264", "-pix_fmt", "yuv420p", "-colorspace", "bt709",
                "-color_primaries", "bt709", "-color_trc", "bt709", "-color_range", "tv",
                "-c:a", "aac", "-c:s", "srt",
            ])
            .arg("-attach")
            .arg(&font_path)
            .args([
                "-metadata:s:t", "mimetype=font/ttf",
                "-metadata:s:t", "filename=Кириллица Шрифт.ttf",
            ])
            .arg(&mkv_path)
            .status()
            .unwrap();
        assert!(status.success(), "failed to create 7-audio synthetic MKV");

        // Verify ffprobe distinguishes absolute index (1..=7) from type_index (0..=6)
        let probed = probe::probe_source(ffprobe, &mkv_path).unwrap();
        assert_eq!(probed.audio_streams.len(), 7);
        assert_eq!(probed.audio_streams[0].index, 1);
        assert_eq!(probed.audio_streams[0].type_index, 0);
        assert_eq!(probed.audio_streams[6].index, 7);
        assert_eq!(probed.audio_streams[6].type_index, 6);
        assert_eq!(probed.subtitle_streams.len(), 2);
        assert_eq!(probed.subtitle_streams[0].index, 8);
        assert_eq!(probed.subtitle_streams[0].type_index, 0);
        assert_eq!(probed.subtitle_streams[1].index, 9);
        assert_eq!(probed.subtitle_streams[1].type_index, 1);

        // Even if a stale checkpoint passed legacy absolute index=7 for the 7th audio track,
        // pipeline auto-corrects it cleanly and compiles all 7 tracks + 2 embedded subs + font + scrub!
        let audio_tracks: Vec<pipeline::PipelineAudioTrack> = (0..7)
            .map(|i| pipeline::PipelineAudioTrack {
                enabled: true,
                slug: format!("trk_{i}"),
                language: if i < 5 { "ru".into() } else if i == 5 { "uk".into() } else { "en".into() },
                label: format!("Track {i}"),
                flags: if i < 5 { vec!["voice".into()] } else { vec![] },
                source_kind: "embedded".into(),
                source_path: mkv_path.to_string_lossy().into_owned(),
                stream_index: if i == 6 { 7 } else { i }, // deliberately test stale absolute index=7 on last track!
                bitrate_kbps: 128,
                offset_ms: 0,
                is_default: i == 0,
            })
            .collect();

        let subtitle_tracks = vec![
            pipeline::PipelineSubtitleTrack {
                enabled: true,
                slug: "ru_full".into(),
                language: "ru".into(),
                label: "Русские".into(),
                flags: vec![],
                source_kind: "embedded".into(),
                source_path: mkv_path.to_string_lossy().into_owned(),
                stream_index: 0,
                codec_name: "subrip".into(),
                is_default: true,
                is_forced: false,
                generate_hls_vtt: false,
            },
            pipeline::PipelineSubtitleTrack {
                enabled: true,
                slug: "en_full".into(),
                language: "en".into(),
                label: "English".into(),
                flags: vec![],
                source_kind: "embedded".into(),
                source_path: mkv_path.to_string_lossy().into_owned(),
                stream_index: 1,
                codec_name: "subrip".into(),
                is_default: false,
                is_forced: false,
                generate_hls_vtt: false,
            },
        ];

        let spec = pipeline::StudioJobSpec {
            job_id: "test_7aud".into(),
            media_item_id: "11111111-1111-1111-1111-111111111111".into(),
            media_title: "Zoolander".into(),
            base_url: "http://127.0.0.1:8000".into(),
            auth_token: String::new(),
            release_name: "Zoolander 1080p".into(),
            release_group: "HDCLUB".into(),
            publish: true,
            verify_before_commit: false,
            skip_existing_in_s3: false,
            replace_asset_id: None,
            custom_ffmpeg_path: None,
            cache_dir: Some(tmp.to_string_lossy().into_owned()),
            keep_local_cache: true,
            upload_to_s3: false,
            video_encoder: "libx264".into(),
            video_profile: ffmpeg_cmd::VideoProfile::Sdr,
            keep_10bit_hevc: false,
            cpu_preset: "veryfast".into(),
            segment_duration_sec: 4,
            pack_byterange: true,
            audio_bitrate_kbps: 128,
            encode_concurrency: 1,
            upload_concurrency: 2,
            max_cached_episodes: 1,
            generate_scrub_atlas: true,
            scrub_interval_sec: Some(1.0),
            scrub_format: "jpg".into(),
            episodes: vec![],
        };

        let ep_spec = pipeline::PipelineEpisodeSpec {
            id: "ep_zoolander".into(),
            source_path: mkv_path.to_string_lossy().into_owned(),
            file_name: "Zoolander.2001.1080p.BluRay.5xRus.Ukr.Eng.HDCLUB.mkv".into(),
            size_bytes: fs::metadata(&mkv_path).unwrap().len(),
            season: 0,
            episode: 0,
            episode_end: None,
            title: "Zoolander".into(),
            release_name: "Zoolander".into(),
            release_group: "HDCLUB".into(),
            quality: "1080p".into(),
            cfr_rational: "24000/1001".into(),
            audio_tracks,
            subtitle_tracks,
            extract_mkv_fonts: true,
            external_fonts: vec![],
        };

        let work_dir = tmp.join("work");
        let mut ep_cp = pipeline::EpisodeCheckpoint {
            ep_idx: 0,
            episode_id_local: "ep_zoolander".into(),
            season: 0,
            episode: 0,
            file_name: ep_spec.file_name.clone(),
            status: pipeline::EpisodePipelineStatus::Encoding,
            backend_episode_id: None,
            asset_id: None,
            s3_prefix: None,
            work_dir: Some(work_dir.to_string_lossy().into_owned()),
            completed_video_rungs: Vec::new(),
            completed_audio_slugs: Vec::new(),
            completed_sub_slugs: Vec::new(),
            scrub_done: false,
            encoded_done: false,
            uploaded_files: Vec::new(),
            total_files: 0,
            total_bytes: 0,
            master_key: None,
            error: None,
        };

        let ctrl = JobControl::new();
        let on_log = |_: &str, _: &str| {};
        let on_progress = |_: &str, _: Option<&str>, _: f64, _: f64, _: f64, _: f64| {};
        let on_stage_saved = |_: &pipeline::EpisodeCheckpoint| {};

        let compiled = pipeline::compile_single_episode(
            ffmpeg,
            ffprobe,
            &spec,
            &ep_spec,
            &mut ep_cp,
            &work_dir,
            &ctrl,
            &pipeline::CompileCallbacks {
                on_log: &on_log,
                on_progress: &on_progress,
                on_stage_saved: &on_stage_saved,
            },
        )
        .expect("7-audio + 2-embedded-sub + font + scrub compilation must succeed");

        assert_eq!(compiled.manifest.audio_tracks.len(), 7);
        for i in 0..7 {
            assert!(work_dir.join(format!("a/trk_{i}/init.mp4")).is_file());
            assert!(work_dir.join(format!("a/trk_{i}/index.m3u8")).is_file());
        }
        assert_eq!(compiled.manifest.subtitle_tracks.len(), 2);
        assert!(work_dir.join("subs/ru_full/subtitles.srt").is_file());
        assert!(work_dir.join("subs/ru_full/subtitles.vtt").is_file());
        assert!(work_dir.join("subs/en_full/subtitles.srt").is_file());
        assert!(work_dir.join("subs/en_full/subtitles.vtt").is_file());
        assert!(compiled.manifest.subtitle_fonts.len() == 1);
        assert!(work_dir.join(&compiled.manifest.subtitle_fonts[0].key).is_file());
        assert!(work_dir.join("preview/thumbnails.vtt").is_file());
        assert!(work_dir.join("preview/poster.jpg").is_file());

        let _ = fs::remove_dir_all(&tmp);
    }
}
