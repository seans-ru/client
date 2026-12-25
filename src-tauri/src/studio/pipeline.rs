use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};

use super::ffmpeg_cmd::{
    build_audio_hls_args, build_video_hls_args, kill_process_tree, AudioEncodeParams,
    ProgressPipeParser, VideoEncodeParams, VideoEncoder, VideoProfile,
};
use super::ffmpeg_fetch::{configure_no_window, default_cache_dir, locate_ffmpeg};
use super::manifest::{
    compute_variant_bandwidths, count_playlist_segments, finalize_manifest_and_checksums,
    is_completed_hls_stage, pack_hls_stage_byterange, render_master_playlist, HlsManifest,
    ManifestAudioTrack, ManifestPreview, ManifestSource, ManifestSubtitleFont,
    ManifestSubtitleTrack, ManifestVariant, MasterPlaylistAudio, MasterPlaylistSubtitle,
    MasterPlaylistVariant, DEFAULT_PACKED_CHUNK_BYTES,
};
use super::probe::{
    adapt_rung_bitrates_to_source, cap_ladder, estimate_source_video_kbps,
    probe_init_segment_in_dir, probe_source, HdrKind, ProbeResult,
};
use super::scrub::generate_scrub_sprites;
use super::subtitles::{
    allocate_slug, build_audio_slug, build_subtitle_slug, convert_to_webvtt,
    copy_and_normalize_external_subtitle, extract_embedded_subtitle, extract_mkv_fonts,
    write_segmented_hls_vtt,
};
use super::uploader::{
    api_agent, collect_ordered_episode_files, commit_upload_session, fetch_existing_media_assets,
    init_upload_session, presign_files_batched, upload_presigned_batch_with_stats,
    verify_upload_session, PresignRequestItem, UploadEpisodeSlot,
};

pub const EVENT_JOB_PROGRESS: &str = "studio://job-progress";
pub const EVENT_EPISODE_FINISHED: &str = "studio://episode-finished";
pub const EVENT_LOG: &str = "studio://log";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EpisodePipelineStatus {
    Pending,
    Encoding,
    Encoded,
    Uploading,
    Uploaded,
    Committed,
    Skipped,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobRunStatus {
    Running,
    Paused,
    Completed,
    Cancelled,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PipelineAudioTrack {
    pub enabled: bool,
    pub slug: String,
    pub language: String,
    pub label: String,
    pub flags: Vec<String>,
    /// `"embedded" | "external" | "alternate_video"`
    pub source_kind: String,
    pub source_path: String,
    pub stream_index: usize,
    pub bitrate_kbps: u32,
    pub offset_ms: i32,
    pub is_default: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PipelineSubtitleTrack {
    pub enabled: bool,
    pub slug: String,
    pub language: String,
    pub label: String,
    pub flags: Vec<String>,
    /// `"embedded" | "external"`
    pub source_kind: String,
    pub source_path: String,
    pub stream_index: usize,
    pub codec_name: String,
    pub is_default: bool,
    pub is_forced: bool,
    pub generate_hls_vtt: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PipelineEpisodeSpec {
    pub id: String,
    pub source_path: String,
    pub file_name: String,
    pub size_bytes: u64,
    pub season: i32,
    pub episode: i32,
    pub episode_end: Option<i32>,
    pub title: String,
    pub release_name: String,
    pub release_group: String,
    pub quality: String,
    pub cfr_rational: String,
    pub audio_tracks: Vec<PipelineAudioTrack>,
    pub subtitle_tracks: Vec<PipelineSubtitleTrack>,
    #[serde(default)]
    pub extract_mkv_fonts: bool,
    #[serde(default)]
    pub external_fonts: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioJobSpec {
    pub job_id: String,
    pub media_item_id: String,
    #[serde(default)]
    pub media_title: String,
    pub base_url: String,
    #[serde(skip_serializing, default)]
    pub auth_token: String,
    pub release_name: String,
    #[serde(default)]
    pub release_group: String,
    #[serde(default = "default_true")]
    pub publish: bool,
    #[serde(default = "default_true")]
    pub verify_before_commit: bool,
    #[serde(default = "default_true")]
    pub skip_existing_in_s3: bool,
    #[serde(default)]
    pub replace_asset_id: Option<String>,
    #[serde(default)]
    pub custom_ffmpeg_path: Option<String>,
    #[serde(default)]
    pub cache_dir: Option<String>,
    #[serde(default)]
    pub keep_local_cache: bool,
    #[serde(default = "default_true")]
    pub upload_to_s3: bool,
    pub video_encoder: String,
    pub video_profile: VideoProfile,
    #[serde(default)]
    pub keep_10bit_hevc: bool,
    #[serde(default = "default_cpu_preset")]
    pub cpu_preset: String,
    #[serde(default = "default_seg_sec")]
    pub segment_duration_sec: u32,
    #[serde(default = "default_true")]
    pub pack_byterange: bool,
    #[serde(default = "default_audio_kbps")]
    pub audio_bitrate_kbps: u32,
    #[serde(default = "default_one")]
    pub encode_concurrency: u32,
    #[serde(default = "default_upload_conc")]
    pub upload_concurrency: u32,
    #[serde(default = "default_max_cached")]
    pub max_cached_episodes: usize,
    #[serde(default = "default_true")]
    pub generate_scrub_atlas: bool,
    #[serde(default)]
    pub scrub_interval_sec: Option<f64>,
    #[serde(default = "default_scrub_format")]
    pub scrub_format: String,
    pub episodes: Vec<PipelineEpisodeSpec>,
}

fn default_true() -> bool {
    true
}
fn default_cpu_preset() -> String {
    "medium".to_string()
}
fn default_seg_sec() -> u32 {
    8
}
fn default_audio_kbps() -> u32 {
    160
}
fn default_one() -> u32 {
    1
}
fn default_upload_conc() -> u32 {
    8
}
fn default_max_cached() -> usize {
    2
}
fn default_scrub_format() -> String {
    "jpg".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EpisodeCheckpoint {
    pub ep_idx: usize,
    pub episode_id_local: String,
    pub season: i32,
    pub episode: i32,
    pub file_name: String,
    pub status: EpisodePipelineStatus,
    #[serde(default)]
    pub backend_episode_id: Option<String>,
    #[serde(default)]
    pub asset_id: Option<String>,
    #[serde(default)]
    pub s3_prefix: Option<String>,
    #[serde(default)]
    pub work_dir: Option<String>,
    #[serde(default)]
    pub completed_video_rungs: Vec<String>,
    #[serde(default)]
    pub completed_audio_slugs: Vec<String>,
    #[serde(default)]
    pub completed_sub_slugs: Vec<String>,
    #[serde(default)]
    pub scrub_done: bool,
    #[serde(default)]
    pub encoded_done: bool,
    #[serde(default)]
    pub uploaded_files: Vec<String>,
    #[serde(default)]
    pub total_files: usize,
    #[serde(default)]
    pub total_bytes: u64,
    #[serde(default)]
    pub master_key: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobCheckpoint {
    pub version: u32,
    pub job_id: String,
    pub media_item_id: String,
    pub media_title: String,
    pub session_id: Option<String>,
    pub status: JobRunStatus,
    pub updated_at: String,
    pub spec: StudioJobSpec,
    pub episodes: Vec<EpisodeCheckpoint>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResumableJobInfo {
    pub job_id: String,
    pub media_item_id: String,
    pub media_title: String,
    pub release_name: String,
    pub status: JobRunStatus,
    pub updated_at: String,
    pub total_episodes: usize,
    pub completed_episodes: usize,
    pub failed_episodes: usize,
    pub remaining_episodes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveEpisodeProgress {
    pub ep_idx: usize,
    pub file_name: String,
    pub season: i32,
    pub episode: i32,
    pub stage: String,
    pub rung: Option<String>,
    pub pct: f64,
    pub fps: f64,
    pub speed: f64,
    pub bitrate_kbps: f64,
    pub eta_sec: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveUploadProgress {
    pub ep_idx: usize,
    pub file_name: String,
    pub files_done: usize,
    pub files_total: usize,
    pub uploaded_bytes: u64,
    pub total_bytes: u64,
    pub bytes_per_sec: f64,
    #[serde(default)]
    pub active_workers: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobProgressEvent {
    pub job_id: String,
    pub status: JobRunStatus,
    pub overall_pct: f64,
    pub done_episodes: usize,
    pub total_episodes: usize,
    pub failed_episodes: usize,
    pub skipped_episodes: usize,
    pub active: Option<ActiveEpisodeProgress>,
    pub upload: Option<ActiveUploadProgress>,
    pub episode_states: Vec<EpisodeCheckpoint>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EpisodeFinishedEvent {
    pub job_id: String,
    pub ep_idx: usize,
    pub status: EpisodePipelineStatus,
    pub upload_id: Option<String>,
    pub master_key: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioLogEvent {
    pub job_id: String,
    pub ep_idx: Option<usize>,
    pub level: String,
    pub message: String,
}

/// Runtime control flags for an active pipeline job.
#[derive(Clone)]
pub struct JobControl {
    pub pause: Arc<AtomicBool>,
    pub cancel: Arc<AtomicBool>,
    pub skip_current: Arc<AtomicBool>,
    pub active_pid: Arc<AtomicU32>,
}

impl JobControl {
    pub fn new() -> Self {
        Self {
            pause: Arc::new(AtomicBool::new(false)),
            cancel: Arc::new(AtomicBool::new(false)),
            skip_current: Arc::new(AtomicBool::new(false)),
            active_pid: Arc::new(AtomicU32::new(0)),
        }
    }

    pub fn kill_active_child(&self) {
        let pid = self.active_pid.swap(0, Ordering::SeqCst);
        if pid != 0 {
            kill_process_tree(pid);
        }
    }
}

/// Callback hooks so `compile_single_episode` can be driven both by Tauri events and by unit/integration tests.
pub struct CompileCallbacks<'a> {
    pub on_log: &'a (dyn Fn(&str, &str) + Sync),
    pub on_progress: &'a (dyn Fn(&str, Option<&str>, f64, f64, f64, f64) + Sync),
    pub on_stage_saved: &'a (dyn Fn(&EpisodeCheckpoint) + Sync),
}

/// Result of locally compiling a single episode into an fMP4 HLS v7 directory.
#[derive(Debug, Clone)]
pub struct CompiledEpisodeOutput {
    pub ep_idx: usize,
    pub work_dir: PathBuf,
    pub manifest: HlsManifest,
    #[allow(dead_code)]
    pub max_quality: String,
}

#[derive(Debug, Clone)]
struct EpisodeUploadInitItem {
    season: i32,
    episode: i32,
    episode_end: Option<i32>,
    title: String,
    release_name: String,
}

pub fn emit_log_event(app: Option<&AppHandle>, job_id: &str, ep_idx: Option<usize>, level: &str, message: &str) {
    emit_log(app, job_id, ep_idx, level, message);
}

fn emit_log(app: Option<&AppHandle>, job_id: &str, ep_idx: Option<usize>, level: &str, message: &str) {
    if let Some(app) = app {
        let _ = app.emit(
            EVENT_LOG,
            StudioLogEvent {
                job_id: job_id.to_string(),
                ep_idx,
                level: level.to_string(),
                message: message.to_string(),
            },
        );
    }
}

pub fn emit_job_progress_event(app: Option<&AppHandle>, cp: &JobCheckpoint) {
    emit_progress_snapshot(app, cp, None, None);
}

fn emit_episode_finished(app: Option<&AppHandle>, job_id: &str, ep_idx: usize, cp: &EpisodeCheckpoint) {
    if let Some(app) = app {
        let _ = app.emit(
            EVENT_EPISODE_FINISHED,
            EpisodeFinishedEvent {
                job_id: job_id.to_string(),
                ep_idx,
                status: cp.status,
                upload_id: cp.asset_id.clone(),
                master_key: cp.master_key.clone(),
                error: cp.error.clone(),
            },
        );
    }
}

fn load_stderr_tail<R: Read + Send + 'static>(stderr: R) -> Arc<Mutex<String>> {
    let buf = Arc::new(Mutex::new(String::new()));
    let buf_clone = buf.clone();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stderr);
        let mut line = String::new();
        while let Ok(n) = reader.read_line(&mut line) {
            if n == 0 {
                break;
            }
            if let Ok(mut g) = buf_clone.lock() {
                if g.len() > 4096 {
                    let drain = g.len() - 3072;
                    g.drain(..drain);
                }
                g.push_str(&line);
            }
            line.clear();
        }
    });
    buf
}

/// Spawn an FFmpeg process with `-progress pipe:1 -nostats`, stream parsed progress, and support
/// instant tree cancellation (`taskkill /PID <pid> /T /F` on Windows).
fn run_ffmpeg_with_progress(
    ffmpeg_path: &Path,
    args: &[String],
    expected_duration_sec: f64,
    workdir: Option<&Path>,
    control: &JobControl,
    callbacks: &CompileCallbacks<'_>,
    stage_label: &str,
    rung_label: Option<&str>,
) -> Result<(), String> {
    if control.cancel.load(Ordering::SeqCst) || control.pause.load(Ordering::SeqCst) {
        return Err("__PAUSED_OR_CANCELLED__".to_string());
    }
    control.skip_current.store(false, Ordering::SeqCst);

    let mut cmd = Command::new(ffmpeg_path);
    if let Some(dir) = workdir {
        cmd.current_dir(dir);
    }
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure_no_window(&mut cmd);

    let mut child: Child = cmd
        .spawn()
        .map_err(|e| format!("Не удалось запустить ffmpeg: {e}"))?;
    let pid = child.id();
    control.active_pid.store(pid, Ordering::SeqCst);

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let stderr_tail = stderr.map(load_stderr_tail);

    let mut parser = ProgressPipeParser::new();
    let mut last_emit = Instant::now() - Duration::from_secs(1);
    let mut last_log = Instant::now() - Duration::from_secs(10);
    let mut last_logged_bucket: i32 = -1;
    let is_video_stage = rung_label.is_some();

    if let Some(out) = stdout {
        let mut reader = BufReader::new(out);
        let mut line = String::new();
        while let Ok(n) = reader.read_line(&mut line) {
            if n == 0 {
                break;
            }
            if control.cancel.load(Ordering::SeqCst)
                || control.pause.load(Ordering::SeqCst)
                || control.skip_current.load(Ordering::SeqCst)
            {
                kill_process_tree(pid);
                control.active_pid.store(0, Ordering::SeqCst);
                let _ = child.wait();
                if control.skip_current.load(Ordering::SeqCst) {
                    return Err("__SKIPPED__".to_string());
                }
                return Err("__PAUSED_OR_CANCELLED__".to_string());
            }

            if let Some(sample) = parser.feed_line(&line) {
                let dur = if expected_duration_sec.is_finite() && expected_duration_sec > 0.1 {
                    expected_duration_sec
                } else {
                    1.0
                };
                let pct = if sample.done {
                    100.0
                } else {
                    ((sample.out_time_sec / dur) * 100.0).clamp(0.0, 99.5)
                };
                let eta_sec = if sample.speed > 0.05 && !sample.done {
                    Some(((dur - sample.out_time_sec).max(0.0)) / sample.speed)
                } else {
                    None
                };

                if last_emit.elapsed() >= Duration::from_millis(250) || sample.done {
                    (callbacks.on_progress)(
                        stage_label,
                        rung_label,
                        pct,
                        sample.fps,
                        sample.speed,
                        sample.bitrate_kbps,
                    );
                    last_emit = Instant::now();
                }
                let bucket = (pct / 15.0).floor() as i32;
                if !sample.done
                    && ((last_log.elapsed() >= Duration::from_secs(10) && bucket != last_logged_bucket)
                        || (last_log.elapsed() >= Duration::from_secs(15)))
                {
                    let rung_str = rung_label.unwrap_or(stage_label);
                    if is_video_stage || sample.fps > 0.1 {
                        (callbacks.on_log)(
                            "info",
                            &format!(
                                "{rung_str}: {pct:.1}% · {:.1} fps · {:.2}x",
                                sample.fps, sample.speed
                            ),
                        );
                    } else {
                        (callbacks.on_log)(
                            "info",
                            &format!("{rung_str}: {pct:.1}% · {:.2}x", sample.speed),
                        );
                    }
                    last_log = Instant::now();
                    last_logged_bucket = bucket;
                }
                let _ = eta_sec;
            }
            line.clear();
        }
    }

    let status = child.wait().map_err(|e| format!("Ожидание ffmpeg: {e}"))?;
    control.active_pid.store(0, Ordering::SeqCst);

    if control.skip_current.load(Ordering::SeqCst) {
        return Err("__SKIPPED__".to_string());
    }
    if control.cancel.load(Ordering::SeqCst) || control.pause.load(Ordering::SeqCst) {
        return Err("__PAUSED_OR_CANCELLED__".to_string());
    }

    if !status.success() {
        let tail = stderr_tail
            .and_then(|b| b.lock().ok().map(|g| g.clone()))
            .unwrap_or_default();
        let lines: Vec<&str> = tail
            .lines()
            .filter(|l| !l.trim().is_empty())
            .rev()
            .take(3)
            .collect();
        let short = if lines.is_empty() {
            "ffmpeg завершился с ошибкой".to_string()
        } else {
            lines.into_iter().rev().collect::<Vec<_>>().join(" | ")
        };
        return Err(format!(
            "{stage_label} ({status}): {}",
            short.chars().take(300).collect::<String>()
        ));
    }

    (callbacks.on_progress)(stage_label, rung_label, 100.0, 0.0, 0.0, 0.0);
    Ok(())
}

/// Compile a single episode locally into an fMP4 HLS v7 directory (`v/*`, `a/*`, `subs/*`,
/// `preview/*`, `master.m3u8`, `checksums.sha256`, `manifest.json`).
/// Supports stage-level resume (`cp.completed_video_rungs`, `cp.completed_audio_slugs`, etc.).
pub fn compile_single_episode(
    ffmpeg_path: &Path,
    ffprobe_path: &Path,
    spec: &StudioJobSpec,
    ep: &PipelineEpisodeSpec,
    cp: &mut EpisodeCheckpoint,
    episode_work_dir: &Path,
    control: &JobControl,
    callbacks: &CompileCallbacks<'_>,
) -> Result<CompiledEpisodeOutput, String> {
    fs::create_dir_all(episode_work_dir)
        .map_err(|e| format!("Не удалось создать каталог серии: {e}"))?;

    (callbacks.on_progress)("probe", None, 0.0, 0.0, 0.0, 0.0);
    let probe: ProbeResult = probe_source(ffprobe_path, Path::new(&ep.source_path))?;
    let v0 = probe
        .video_streams
        .first()
        .ok_or_else(|| format!("В файле {} не найден видеопоток", ep.file_name))?;

    let duration_sec = if probe.duration_sec > 0.1 {
        probe.duration_sec
    } else {
        1.0
    };
    let duration_ms = (duration_sec * 1000.0).round() as u64;
    let seg_sec = spec.segment_duration_sec.clamp(2, 12);
    let encoder = VideoEncoder::from_str_name(&spec.video_encoder);
    // Determine codec family from the actual video encoder so h264_nvenc never gets throttled to HEVC bitrates.
    let is_hevc = encoder.is_hevc();
    let cfr_rational = match super::ffmpeg_cmd::validate_cfr_rational(&ep.cfr_rational) {
        Ok(valid) => valid,
        Err(_) => v0.suggested_cfr.clone(),
    };

    // 1. Video ladder (fMP4 HLS v7, video-only)
    let mut rungs = cap_ladder(
        v0.width,
        v0.height,
        v0.sar_num,
        v0.sar_den,
        None,
        is_hevc,
        spec.video_profile == VideoProfile::Anime10Bit,
        match spec.video_profile {
            VideoProfile::FastPreview => "fast_preview",
            VideoProfile::Single1080p => "single_1080p",
            _ => "sdr",
        },
    );
    let src_video_kbps = estimate_source_video_kbps(&probe);
    adapt_rung_bitrates_to_source(&mut rungs, src_video_kbps, is_hevc);

    let mut manifest_variants = Vec::with_capacity(rungs.len());
    let mut master_variants = Vec::with_capacity(rungs.len());
    let primary_audio_bps = (spec.audio_bitrate_kbps.clamp(64, 320) as u64) * 1000;

    for rung in &rungs {
        let rung_dir = episode_work_dir.join("v").join(&rung.name);
        let stage_label = format!("video_{}", rung.name);

        if !(cp.completed_video_rungs.contains(&rung.name) && is_completed_hls_stage(&rung_dir)) {
            let _ = fs::remove_dir_all(&rung_dir);
            fs::create_dir_all(&rung_dir)
                .map_err(|e| format!("Не удалось создать каталог v/{}: {e}", rung.name))?;
            let args = build_video_hls_args(&VideoEncodeParams {
                input_path: ep.source_path.clone(),
                out_dir: rung_dir.to_string_lossy().into_owned(),
                rung: rung.clone(),
                encoder,
                profile: spec.video_profile,
                hdr_kind: v0.hdr_kind,
                cfr_rational: cfr_rational.clone(),
                segment_duration_sec: seg_sec,
                has_zscale: true,
                keep_10bit_hevc: spec.keep_10bit_hevc,
                cpu_preset: spec.cpu_preset.clone(),
                src_is_10bit: v0.is_10bit,
            })?;
            (callbacks.on_log)(
                "info",
                &format!(
                    "Кодирование v/{} ({}x{}, {}, {})…",
                    rung.name,
                    rung.width,
                    rung.height,
                    encoder.as_ffmpeg_name(),
                    cfr_rational
                ),
            );
            run_ffmpeg_with_progress(
                ffmpeg_path,
                &args,
                duration_sec,
                Some(&rung_dir),
                control,
                callbacks,
                &stage_label,
                Some(&rung.name),
            )?;
            if !cp.completed_video_rungs.contains(&rung.name) {
                cp.completed_video_rungs.push(rung.name.clone());
            }
            (callbacks.on_stage_saved)(cp);
        } else {
            (callbacks.on_log)("info", &format!("Пропуск готовой ступени v/{} (резюме)", rung.name));
        }

        // Post-probe init.mp4 + seg_00000.m4s for exact RFC 6381 CODECS & RESOLUTION (before packing!)
        let fallback_fps = super::probe::parse_frame_rate(&cfr_rational).unwrap_or(v0.fps);
        let init_info = probe_init_segment_in_dir(ffprobe_path, &rung_dir, fallback_fps)?;
        if spec.pack_byterange {
            let _ = pack_hls_stage_byterange(&rung_dir, DEFAULT_PACKED_CHUNK_BYTES)?;
        }
        let stats = dir_segment_stats(&rung_dir)?;
        let (bandwidth, average_bandwidth) = compute_variant_bandwidths(
            stats.total_bytes,
            duration_sec,
            rung.maxrate_kbps as u64 * 1000,
            rung.avg_kbps as u64 * 1000,
            primary_audio_bps,
        );

        let playlist_key = format!("v/{}/index.m3u8", rung.name);
        let init_key = format!("v/{}/init.mp4", rung.name);

        master_variants.push(MasterPlaylistVariant {
            bandwidth,
            average_bandwidth,
            width: init_info.width,
            height: init_info.height,
            fps: init_info.fps,
            video_codecs: init_info.rfc6381_codec.clone(),
            playlist_key: playlist_key.clone(),
        });

        manifest_variants.push(ManifestVariant {
            name: rung.name.clone(),
            width: init_info.width,
            height: init_info.height,
            bandwidth,
            average_bandwidth,
            codecs: init_info.rfc6381_codec,
            fps: init_info.fps,
            playlist_key,
            init_key,
            segment_count: stats.segment_count,
            total_size_bytes: stats.total_bytes,
        });
    }

    // 2. Separate audio-only fMP4 tracks
    let mut used_audio_slugs = HashSet::new();
    let enabled_audio: Vec<&PipelineAudioTrack> =
        ep.audio_tracks.iter().filter(|a| a.enabled).collect();
    let default_audio_idx = enabled_audio
        .iter()
        .position(|a| a.is_default)
        .unwrap_or(0);

    let mut manifest_audio = Vec::new();
    let mut master_audio = Vec::new();

    for (idx, trk) in enabled_audio.iter().enumerate() {
        let base_slug = if !trk.slug.trim().is_empty() {
            trk.slug.clone()
        } else {
            build_audio_slug(&trk.language, &trk.flags, &trk.label)
        };
        let slug = allocate_slug(&base_slug, &mut used_audio_slugs);
        let audio_dir = episode_work_dir.join("a").join(&slug);
        let stage_label = format!("audio_{slug}");
        let kbps = if trk.bitrate_kbps > 0 {
            trk.bitrate_kbps
        } else {
            spec.audio_bitrate_kbps.clamp(64, 320)
        };

        let is_embedded = trk.source_path.trim().is_empty() || trk.source_kind == "embedded";
        let audio_src = if is_embedded {
            ep.source_path.clone()
        } else {
            trk.source_path.clone()
        };
        let effective_audio_index = if is_embedded {
            let total_audio = probe.audio_streams.len();
            if total_audio == 0 {
                return Err(format!(
                    "В файле {} не найдено ни одной аудиодорожки для a/{slug}",
                    ep.file_name
                ));
            }
            if trk.stream_index >= total_audio {
                // Backward-compatible auto-correction for checkpoints saved before #93 where
                // absolute ffprobe stream.index (1..=N) was passed to FFmpeg `-map 0:a:N`.
                if trk.stream_index == total_audio && trk.stream_index > 0 {
                    let corrected = trk.stream_index - 1;
                    (callbacks.on_log)(
                        "warn",
                        &format!(
                            "Скорректирован индекс встроенной озвучки a/{slug}: 0:a:{} → 0:a:{corrected}",
                            trk.stream_index
                        ),
                    );
                    corrected
                } else {
                    return Err(format!(
                        "Индекс аудиодорожки a/{slug} (0:a:{}) выходит за пределы файла (аудиопотоков: {total_audio})",
                        trk.stream_index
                    ));
                }
            } else {
                trk.stream_index
            }
        } else {
            trk.stream_index
        };

        if !(cp.completed_audio_slugs.contains(&slug) && is_completed_hls_stage(&audio_dir)) {
            let _ = fs::remove_dir_all(&audio_dir);
            fs::create_dir_all(&audio_dir)
                .map_err(|e| format!("Не удалось создать каталог a/{slug}: {e}"))?;
            let audio_seg_sec = if spec.pack_byterange {
                seg_sec.max(12)
            } else {
                seg_sec
            };
            let args = build_audio_hls_args(&AudioEncodeParams {
                input_path: audio_src,
                audio_stream_index: effective_audio_index,
                out_dir: audio_dir.to_string_lossy().into_owned(),
                target_duration_sec: duration_sec,
                bitrate_kbps: kbps,
                segment_duration_sec: audio_seg_sec,
                offset_ms: trk.offset_ms,
            });
            (callbacks.on_log)(
                "info",
                &format!("Кодирование озвучки a/{slug} ({}k AAC stereo)…", kbps),
            );
            run_ffmpeg_with_progress(
                ffmpeg_path,
                &args,
                duration_sec,
                Some(&audio_dir),
                control,
                callbacks,
                &stage_label,
                None,
            )?;
            if !cp.completed_audio_slugs.contains(&slug) {
                cp.completed_audio_slugs.push(slug.clone());
            }
            (callbacks.on_stage_saved)(cp);
        }
        if spec.pack_byterange {
            let _ = pack_hls_stage_byterange(&audio_dir, DEFAULT_PACKED_CHUNK_BYTES)?;
        }

        let stats = dir_segment_stats(&audio_dir)?;
        let is_default = idx == default_audio_idx;
        let playlist_key = format!("a/{slug}/index.m3u8");
        let init_key = format!("a/{slug}/init.mp4");

        master_audio.push(MasterPlaylistAudio {
            slug: slug.clone(),
            name: if trk.label.is_empty() { slug.clone() } else { trk.label.clone() },
            language: trk.language.clone(),
            channels: 2,
            is_default,
        });
        manifest_audio.push(ManifestAudioTrack {
            slug,
            language: trk.language.clone(),
            label: if trk.label.is_empty() { trk.label.clone() } else { trk.label.clone() },
            flags: trk.flags.clone(),
            codec: "aac".to_string(),
            codecs: "mp4a.40.2".to_string(),
            channels: 2,
            bitrate_bps: kbps as u64 * 1000,
            is_default,
            playlist_key,
            init_key,
            segment_count: stats.segment_count,
            total_size_bytes: stats.total_bytes,
        });
    }

    // 3. Subtitles (.ass/.ssa/.srt + .vtt + optional segmented HLS VTT) & MKV font attachments
    let subs_root = episode_work_dir.join("subs");
    let mut used_sub_slugs = HashSet::new();
    let enabled_subs: Vec<&PipelineSubtitleTrack> =
        ep.subtitle_tracks.iter().filter(|s| s.enabled).collect();
    let mut manifest_subs = Vec::new();
    let mut master_subs = Vec::new();

    for sub in enabled_subs {
        if matches!(
            sub.codec_name.as_str(),
            "hdmv_pgs_subtitle" | "dvd_subtitle" | "dvb_subtitle" | "xsub"
        ) {
            (callbacks.on_log)(
                "warn",
                &format!(
                    "Пропуск графических субтитров ({}) — WebVTT невозможен без OCR",
                    sub.codec_name
                ),
            );
            continue;
        }
        let base_slug = if !sub.slug.trim().is_empty() {
            sub.slug.clone()
        } else {
            build_subtitle_slug(&sub.language, "full", sub.is_forced, &sub.label)
        };
        let slug = allocate_slug(&base_slug, &mut used_sub_slugs);
        let sub_dir = subs_root.join(&slug);

        if !cp.completed_sub_slugs.contains(&slug) {
            fs::create_dir_all(&sub_dir)
                .map_err(|e| format!("Не удалось создать каталог subs/{slug}: {e}"))?;

            let is_embedded_sub = sub.source_path.trim().is_empty() || sub.source_kind == "embedded";
            let src_sub = if is_embedded_sub {
                ep.source_path.clone()
            } else {
                sub.source_path.clone()
            };
            let effective_sub_index = if is_embedded_sub {
                let total_subs = probe.subtitle_streams.len();
                if total_subs == 0 {
                    return Err(format!(
                        "В файле {} не найдено субтитров для subs/{slug}",
                        ep.file_name
                    ));
                }
                if sub.stream_index >= total_subs {
                    if sub.stream_index == total_subs && sub.stream_index > 0 {
                        let corrected = sub.stream_index - 1;
                        (callbacks.on_log)(
                            "warn",
                            &format!(
                                "Скорректирован индекс встроенных субтитров subs/{slug}: 0:s:{} → 0:s:{corrected}",
                                sub.stream_index
                            ),
                        );
                        corrected
                    } else {
                        return Err(format!(
                            "Индекс субтитров subs/{slug} (0:s:{}) выходит за пределы файла (потоков субтитров: {total_subs})",
                            sub.stream_index
                        ));
                    }
                } else {
                    sub.stream_index
                }
            } else {
                sub.stream_index
            };

            let orig_file_name = if !is_embedded_sub {
                copy_and_normalize_external_subtitle(Path::new(&src_sub), &sub_dir)?
            } else {
                extract_embedded_subtitle(
                    ffmpeg_path,
                    Path::new(&src_sub),
                    effective_sub_index,
                    &sub.codec_name,
                    &sub_dir,
                )?
            };

            let orig_ext = Path::new(&orig_file_name)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("srt")
                .to_ascii_lowercase();

            let (vtt_key, hls_playlist_key) = if orig_ext == "vtt" {
                let vk = format!("subs/{slug}/{orig_file_name}");
                let hls_k = if sub.generate_hls_vtt {
                    let content = fs::read_to_string(sub_dir.join(&orig_file_name)).unwrap_or_default();
                    let (_, max_dur) =
                        write_segmented_hls_vtt(&content, duration_sec, seg_sec as f64, &sub_dir)?;
                    let _ = max_dur;
                    Some(format!("subs/{slug}/index.m3u8"))
                } else {
                    None
                };
                (Some(vk), hls_k)
            } else {
                let vtt_path = sub_dir.join("subtitles.vtt");
                match convert_to_webvtt(ffmpeg_path, &sub_dir.join(&orig_file_name), &vtt_path) {
                    Ok(()) => {
                        let hls_k = if sub.generate_hls_vtt {
                            let content = fs::read_to_string(&vtt_path).unwrap_or_default();
                            write_segmented_hls_vtt(&content, duration_sec, seg_sec as f64, &sub_dir)?;
                            Some(format!("subs/{slug}/index.m3u8"))
                        } else {
                            None
                        };
                        (Some(format!("subs/{slug}/subtitles.vtt")), hls_k)
                    }
                    Err(err) => {
                        (callbacks.on_log)(
                            "warn",
                            &format!("Не удалось сконвертировать WebVTT для subs/{slug}: {err}"),
                        );
                        (None, None)
                    }
                }
            };

            let mut sub_size_bytes = 0u64;
            let mut ass_key = None;
            let mut srt_key = None;
            match orig_ext.as_str() {
                "ass" | "ssa" => ass_key = Some(format!("subs/{slug}/{orig_file_name}")),
                "srt" => srt_key = Some(format!("subs/{slug}/{orig_file_name}")),
                _ => {}
            }
            for entry in fs::read_dir(&sub_dir).into_iter().flatten().flatten() {
                if let Ok(m) = entry.metadata() {
                    if m.is_file() {
                        sub_size_bytes += m.len();
                    }
                }
            }

            let label = if sub.label.is_empty() { slug.clone() } else { sub.label.clone() };
            if let Some(ref hls_key) = hls_playlist_key {
                master_subs.push(MasterPlaylistSubtitle {
                    name: label.clone(),
                    language: sub.language.clone(),
                    is_default: sub.is_default,
                    is_forced: sub.is_forced,
                    playlist_key: hls_key.clone(),
                });
            }
            manifest_subs.push(ManifestSubtitleTrack {
                slug: slug.clone(),
                language: sub.language.clone(),
                label,
                flags: sub.flags.clone(),
                is_default: sub.is_default,
                is_forced: sub.is_forced,
                vtt_key,
                ass_key,
                srt_key,
                hls_playlist_key,
                size_bytes: sub_size_bytes,
            });
            cp.completed_sub_slugs.push(slug);
            (callbacks.on_stage_saved)(cp);
        } else {
            // Reconstruct manifest entry on resume
            let mut sub_size_bytes = 0u64;
            let mut ass_key = None;
            let mut srt_key = None;
            let mut vtt_key = None;
            let mut hls_playlist_key = None;
            if let Ok(rd) = fs::read_dir(&sub_dir) {
                for ent in rd.flatten() {
                    if let Ok(m) = ent.metadata() {
                        if m.is_file() {
                            sub_size_bytes += m.len();
                            if let Some(name) = ent.file_name().to_str() {
                                match name {
                                    "subtitles.ass" | "subtitles.ssa" => {
                                        ass_key = Some(format!("subs/{slug}/{name}"))
                                    }
                                    "subtitles.srt" => {
                                        srt_key = Some(format!("subs/{slug}/{name}"))
                                    }
                                    "subtitles.vtt" => {
                                        vtt_key = Some(format!("subs/{slug}/{name}"))
                                    }
                                    "index.m3u8" => {
                                        hls_playlist_key = Some(format!("subs/{slug}/index.m3u8"))
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                }
            }
            let label = if sub.label.is_empty() { slug.clone() } else { sub.label.clone() };
            if let Some(ref hls_key) = hls_playlist_key {
                master_subs.push(MasterPlaylistSubtitle {
                    name: label.clone(),
                    language: sub.language.clone(),
                    is_default: sub.is_default,
                    is_forced: sub.is_forced,
                    playlist_key: hls_key.clone(),
                });
            }
            manifest_subs.push(ManifestSubtitleTrack {
                slug,
                language: sub.language.clone(),
                label,
                flags: sub.flags.clone(),
                is_default: sub.is_default,
                is_forced: sub.is_forced,
                vtt_key,
                ass_key,
                srt_key,
                hls_playlist_key,
                size_bytes: sub_size_bytes,
            });
        }
    }

    // MKV font attachments + external font files
    let mut manifest_fonts = Vec::new();
    if ep.extract_mkv_fonts && !probe.attachments.is_empty() {
        let font_specs: Vec<(usize, String)> = probe
            .attachments
            .iter()
            .filter(|a| {
                let ext = Path::new(&a.filename)
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                matches!(ext.as_str(), "ttf" | "otf" | "ttc")
                    || a.mimetype.to_ascii_lowercase().contains("font")
            })
            .map(|a| (a.index, a.filename.clone()))
            .collect();
        if !font_specs.is_empty() {
            let fonts_dir = subs_root.join("fonts");
            let extracted = extract_mkv_fonts(ffmpeg_path, Path::new(&ep.source_path), &font_specs, &fonts_dir)?;
            for (name, size) in extracted {
                manifest_fonts.push(ManifestSubtitleFont {
                    key: format!("subs/fonts/{name}"),
                    name,
                    size_bytes: size,
                });
            }
        }
    }
    if !ep.external_fonts.is_empty() {
        let fonts_dir = subs_root.join("fonts");
        if fs::create_dir_all(&fonts_dir).is_ok() {
            for (idx, ext_font) in ep.external_fonts.iter().enumerate() {
                let src_p = Path::new(ext_font);
                if !src_p.is_file() {
                    continue;
                }
                let raw_name = src_p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("font.ttf");
                let ext = src_p
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("ttf")
                    .to_ascii_lowercase();
                let safe_name = super::subtitles::sanitize_font_filename(raw_name, idx);
                let _ = ext;
                let dst = fonts_dir.join(&safe_name);
                if fs::copy(src_p, &dst).is_ok() {
                    let size = fs::metadata(&dst).map(|m| m.len()).unwrap_or(0);
                    if size > 0 && !manifest_fonts.iter().any(|f| f.name == safe_name) {
                        manifest_fonts.push(ManifestSubtitleFont {
                            key: format!("subs/fonts/{safe_name}"),
                            name: safe_name,
                            size_bytes: size,
                        });
                    }
                }
            }
        }
    }

    // 4. Scrub-preview 5×5 sprite atlases + deterministic thumbnails.vtt + optional poster.jpg
    let manifest_preview = if spec.generate_scrub_atlas {
        let preview_dir = episode_work_dir.join("preview");
        let vtt_file = preview_dir.join("thumbnails.vtt");
        if !(cp.scrub_done && vtt_file.is_file()) {
            (callbacks.on_progress)("scrub", None, 0.0, 0.0, 0.0, 0.0);
            (callbacks.on_log)("info", "Генерация 5×5 спрайтов превью и thumbnails.vtt…");
            let meta = generate_scrub_sprites(
                ffmpeg_path,
                Path::new(&ep.source_path),
                &preview_dir,
                duration_sec,
                spec.scrub_interval_sec,
                &spec.scrub_format,
                true,
            )?;
            cp.scrub_done = true;
            (callbacks.on_stage_saved)(cp);
            Some(ManifestPreview {
                vtt_key: meta.vtt_key,
                sprite_keys: meta.sprite_keys,
                poster_key: meta.poster_key,
                interval_sec: meta.interval_sec,
                tile_width: meta.tile_width,
                tile_height: meta.tile_height,
                columns: meta.columns,
                rows: meta.rows,
                thumb_count: meta.thumb_count,
            })
        } else {
            let mut sprite_keys = Vec::new();
            if let Ok(rd) = fs::read_dir(&preview_dir) {
                let mut names: Vec<String> = rd
                    .flatten()
                    .filter_map(|e| e.file_name().to_str().map(str::to_string))
                    .filter(|n| n.starts_with("sprite_"))
                    .collect();
                names.sort();
                for n in names {
                    sprite_keys.push(format!("preview/{n}"));
                }
            }
            let poster_key = if preview_dir.join("poster.jpg").is_file() {
                Some("preview/poster.jpg".to_string())
            } else {
                None
            };
            let interval = super::scrub::compute_sprite_interval(duration_sec, spec.scrub_interval_sec);
            let (thumb_count, _) = super::scrub::compute_thumb_count(duration_sec, interval);
            Some(ManifestPreview {
                vtt_key: "preview/thumbnails.vtt".to_string(),
                sprite_keys,
                poster_key,
                interval_sec: interval,
                tile_width: super::scrub::TILE_WIDTH,
                tile_height: super::scrub::TILE_HEIGHT,
                columns: super::scrub::COLS,
                rows: super::scrub::ROWS,
                thumb_count,
            })
        }
    } else {
        None
    };

    // 5. Render master.m3u8 + SHA-256 + checksums.sha256 + manifest.json (written LAST)
    (callbacks.on_progress)("manifest", None, 50.0, 0.0, 0.0, 0.0);
    let master_m3u8 = render_master_playlist(&master_variants, &master_audio, &master_subs)?;
    fs::write(episode_work_dir.join("master.m3u8"), master_m3u8.as_bytes())
        .map_err(|e| format!("Не удалось записать master.m3u8: {e}"))?;

    let manifest = finalize_manifest_and_checksums(
        episode_work_dir,
        ManifestSource {
            filename: ep.file_name.clone(),
            size_bytes: if probe.size_bytes > 0 { probe.size_bytes } else { ep.size_bytes },
            video_codec: v0.codec_name.clone(),
            pix_fmt: v0.pix_fmt.clone(),
            width: v0.width,
            height: v0.height,
            fps: v0.fps,
            hdr_kind: v0.hdr_kind,
        },
        duration_ms,
        seg_sec as f64,
        manifest_variants,
        manifest_audio,
        manifest_subs,
        manifest_fonts,
        manifest_preview,
    )?;

    (callbacks.on_progress)("manifest", None, 100.0, 0.0, 0.0, 0.0);
    let max_quality = manifest
        .variants
        .iter()
        .max_by_key(|v| v.height)
        .map(|v| v.name.clone())
        .unwrap_or_else(|| "1080p".to_string());

    Ok(CompiledEpisodeOutput {
        ep_idx: cp.ep_idx,
        work_dir: episode_work_dir.to_path_buf(),
        manifest,
        max_quality,
    })
}

struct StageStats {
    segment_count: usize,
    total_bytes: u64,
}

fn dir_segment_stats(stage_dir: &Path) -> Result<StageStats, String> {
    let mut file_seg_count = 0usize;
    let mut total_bytes = 0u64;
    for entry in fs::read_dir(stage_dir).map_err(|e| format!("Ошибка чтения {stage_dir:?}: {e}"))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if path.is_file() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Ok(m) = entry.metadata() {
                total_bytes += m.len();
            }
            if name.ends_with(".m4s") || (name.ends_with(".vtt") && name.starts_with("seg_")) {
                file_seg_count += 1;
            }
        }
    }
    // Prefer exact #EXTINF / segment entry count from index.m3u8 so #EXT-X-BYTERANGE playlists
    // report true HLS segment counts rather than consolidated chunk file counts.
    let segment_count = count_playlist_segments(stage_dir)
        .filter(|&c| c > 0)
        .unwrap_or(file_seg_count);
    Ok(StageStats {
        segment_count,
        total_bytes,
    })
}

/// Save checkpoint atomically to `%LOCALAPPDATA%\ru.tedeshi.seans\studio-state\<job_id>.json`.
pub fn save_checkpoint(cp: &JobCheckpoint) -> Result<(), String> {
    let path = super::manifest::checkpoint_file_path(&cp.job_id)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Не удалось создать studio-state: {e}"))?;
    }
    let bytes = serde_json::to_vec_pretty(cp)
        .map_err(|e| format!("Ошибка сериализации чекпоинта: {e}"))?;
    super::manifest::write_atomic(&path, &bytes)
}

pub fn load_checkpoint(job_id: &str) -> Result<JobCheckpoint, String> {
    let path = super::manifest::checkpoint_file_path(job_id)?;
    let raw = fs::read_to_string(&path)
        .map_err(|e| format!("Не удалось прочитать чекпоинт {job_id}: {e}"))?;
    serde_json::from_str(&raw).map_err(|e| format!("Некорректный JSON чекпоинта {job_id}: {e}"))
}

/// Scan `%LOCALAPPDATA%\ru.tedeshi.seans\studio-state\*.json` for resumable jobs.
pub fn list_resumable_jobs() -> Vec<ResumableJobInfo> {
    let Some(dir) = super::ffmpeg_fetch::local_studio_state_dir() else {
        return Vec::new();
    };
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(cp) = serde_json::from_str::<JobCheckpoint>(&raw) else {
            continue;
        };
        if matches!(cp.status, JobRunStatus::Completed | JobRunStatus::Cancelled) {
            continue;
        }
        let completed = cp
            .episodes
            .iter()
            .filter(|e| {
                matches!(
                    e.status,
                    EpisodePipelineStatus::Committed | EpisodePipelineStatus::Skipped
                )
            })
            .count();
        let failed = cp
            .episodes
            .iter()
            .filter(|e| e.status == EpisodePipelineStatus::Failed)
            .count();
        out.push(ResumableJobInfo {
            job_id: cp.job_id.clone(),
            media_item_id: cp.media_item_id.clone(),
            media_title: cp.media_title.clone(),
            release_name: cp.spec.release_name.clone(),
            status: cp.status,
            updated_at: cp.updated_at.clone(),
            total_episodes: cp.episodes.len(),
            completed_episodes: completed,
            failed_episodes: failed,
            remaining_episodes: cp.episodes.len().saturating_sub(completed),
        });
    }
    out.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    out
}

fn now_iso() -> String {
    super::manifest::format_iso8601_utc_now()
}

pub fn format_episode_label(season: i32, episode: i32, episode_end: Option<i32>) -> String {
    if season <= 0 && episode <= 0 {
        return "Фильм".to_string();
    }
    let s = format!("S{:02}", season.max(0));
    let e = format!("E{:02}", episode.max(0));
    if let Some(end) = episode_end.filter(|&end| end > episode) {
        format!("{s}{e}–E{:02}", end)
    } else {
        format!("{s}{e}")
    }
}

fn compute_overall_pct(episodes: &[EpisodeCheckpoint], active_pct: f64) -> (f64, usize, usize, usize) {
    let total = episodes.len().max(1);
    let mut done = 0usize;
    let mut failed = 0usize;
    let mut skipped = 0usize;
    let mut partial_sum = 0.0f64;

    for ep in episodes {
        match ep.status {
            EpisodePipelineStatus::Committed => {
                done += 1;
                partial_sum += 100.0;
            }
            EpisodePipelineStatus::Skipped => {
                done += 1;
                skipped += 1;
                partial_sum += 100.0;
            }
            EpisodePipelineStatus::Failed => {
                failed += 1;
            }
            EpisodePipelineStatus::Uploaded => {
                partial_sum += 90.0;
            }
            EpisodePipelineStatus::Uploading => {
                partial_sum += 80.0;
            }
            EpisodePipelineStatus::Encoded => {
                partial_sum += 65.0;
            }
            EpisodePipelineStatus::Encoding => {
                partial_sum += (active_pct * 0.65).clamp(0.0, 65.0);
            }
            EpisodePipelineStatus::Pending => {}
        }
    }

    let overall = (partial_sum / total as f64).clamp(0.0, 100.0);
    (overall, done, failed, skipped)
}

fn emit_progress_snapshot(
    app: Option<&AppHandle>,
    cp: &JobCheckpoint,
    active: Option<ActiveEpisodeProgress>,
    upload: Option<ActiveUploadProgress>,
) {
    let Some(app) = app else { return };
    let active_pct = active.as_ref().map(|a| a.pct).unwrap_or(0.0);
    let (overall_pct, done_episodes, failed_episodes, skipped_episodes) =
        compute_overall_pct(&cp.episodes, active_pct);
    let _ = app.emit(
        EVENT_JOB_PROGRESS,
        JobProgressEvent {
            job_id: cp.job_id.clone(),
            status: cp.status,
            overall_pct,
            done_episodes,
            total_episodes: cp.episodes.len(),
            failed_episodes,
            skipped_episodes,
            active,
            upload,
            episode_states: cp.episodes.clone(),
        },
    );
}

/// Run the full checkpointed parallel `encode N ‖ checksum + upload N-1` pipeline.
/// Can resume directly from an existing `JobCheckpoint`.
pub fn run_pipeline_job(
    app: Option<AppHandle>,
    spec: StudioJobSpec,
    control: JobControl,
    resume_existing: bool,
) -> Result<JobRunStatus, String> {
    super::manifest::validate_job_id(&spec.job_id)?;
    if let Some(ref cdir) = spec.cache_dir {
        validate_cache_dir(cdir)?;
    }
    let ffmpeg_paths = locate_ffmpeg(spec.custom_ffmpeg_path.as_deref())?;
    let ffmpeg_path = PathBuf::from(&ffmpeg_paths.ffmpeg_path);
    let ffprobe_path = PathBuf::from(&ffmpeg_paths.ffprobe_path);

    let checkpoint_arc = Arc::new(Mutex::new(if resume_existing {
        let mut existing = load_checkpoint(&spec.job_id)?;
        // Inject fresh auth token on resume (tokens are never persisted on disk).
        existing.spec.auth_token = spec.auth_token.clone();
        existing.spec.base_url = spec.base_url.clone();
        existing.status = JobRunStatus::Running;
        // Reset failed episodes back to Pending while preserving already-compiled stages on disk
        // so «Возобновить с чекпоинта» actually retries from the failed stage instead of exiting immediately.
        for ep in &mut existing.episodes {
            if ep.status == EpisodePipelineStatus::Failed {
                ep.status = EpisodePipelineStatus::Pending;
                ep.error = None;
            }
        }
        existing.updated_at = now_iso();
        existing
    } else {
        let episodes = spec
            .episodes
            .iter()
            .enumerate()
            .map(|(ep_idx, ep)| EpisodeCheckpoint {
                ep_idx,
                episode_id_local: ep.id.clone(),
                season: ep.season,
                episode: ep.episode,
                file_name: ep.file_name.clone(),
                status: EpisodePipelineStatus::Pending,
                backend_episode_id: None,
                asset_id: None,
                s3_prefix: None,
                work_dir: None,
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
            })
            .collect();
        JobCheckpoint {
            version: 1,
            job_id: spec.job_id.clone(),
            media_item_id: spec.media_item_id.clone(),
            media_title: spec.media_title.clone(),
            session_id: None,
            status: JobRunStatus::Running,
            updated_at: now_iso(),
            spec: spec.clone(),
            episodes,
        }
    }));

    let save_cp = || {
        if let Ok(mut guard) = checkpoint_arc.lock() {
            guard.updated_at = now_iso();
            let _ = save_checkpoint(&guard);
        }
    };

    emit_log(
        app.as_ref(),
        &spec.job_id,
        None,
        "info",
        &format!(
            "Запуск конвейера ({}, сегмент {} с, макс. кэш SSD: {} сер., PUT потоков: {})",
            spec.video_encoder, spec.segment_duration_sec, spec.max_cached_episodes, spec.upload_concurrency
        ),
    );

    let agent = api_agent();

    // 1. Optional check for episodes already compiled in S3
    if spec.upload_to_s3 && spec.skip_existing_in_s3 && !spec.media_item_id.trim().is_empty() {
        if let Ok(existing) =
            fetch_existing_media_assets(&spec.base_url, &spec.auth_token, &spec.media_item_id)
        {
            let existing_keys: HashSet<(i32, i32)> = existing
                .assets
                .iter()
                .map(|a| (a.season, a.episode))
                .collect();
            if let Ok(mut cp) = checkpoint_arc.lock() {
                for ep in &mut cp.episodes {
                    if ep.status == EpisodePipelineStatus::Pending
                        && ep.asset_id.is_none()
                        && existing_keys.contains(&(ep.season, ep.episode))
                    {
                        ep.status = EpisodePipelineStatus::Skipped;
                        emit_log(
                            app.as_ref(),
                            &spec.job_id,
                            Some(ep.ep_idx),
                            "info",
                            &format!(
                                "S{:02}E{:02} уже есть в S3 — пропущено",
                                ep.season, ep.episode
                            ),
                        );
                        emit_episode_finished(app.as_ref(), &spec.job_id, ep.ep_idx, ep);
                    }
                }
            }
            save_cp();
        }
    }

    // 2. Initialize backend upload session for all episodes needing upload
    if spec.upload_to_s3 {
        let need_init: Vec<EpisodeUploadInitItem> = {
            let cp = checkpoint_arc.lock().map_err(|_| "Сбой блокировки чекпоинта")?;
            cp.episodes
                .iter()
                .filter(|e| {
                    !matches!(
                        e.status,
                        EpisodePipelineStatus::Committed | EpisodePipelineStatus::Skipped
                    ) && e.asset_id.is_none()
                })
                .map(|e| {
                    let ep_spec = &cp.spec.episodes[e.ep_idx];
                    EpisodeUploadInitItem {
                        season: e.season,
                        episode: e.episode,
                        episode_end: ep_spec.episode_end,
                        title: ep_spec.title.clone(),
                        release_name: if ep_spec.release_name.is_empty() {
                            ep_spec.file_name.clone()
                        } else {
                            ep_spec.release_name.clone()
                        },
                    }
                })
                .collect()
        };

        if !need_init.is_empty() {
            let body = serde_json::json!({
                "media_item_id": spec.media_item_id.trim(),
                "release_name": spec.release_name,
                "release_group": spec.release_group,
                "container_format": "fmp4",
                "publish": spec.publish,
                "replace_asset_id": spec.replace_asset_id,
                "episodes": need_init.iter().map(|it| serde_json::json!({
                    "season": it.season,
                    "episode": it.episode,
                    "episode_end": it.episode_end.unwrap_or(0),
                    "title": it.title,
                    "release_name": it.release_name,
                })).collect::<Vec<_>>(),
            });

            let init_resp = init_upload_session(&agent, &spec.base_url, &spec.auth_token, &body)?;
            if let Ok(mut cp) = checkpoint_arc.lock() {
                cp.session_id = Some(init_resp.session_id.clone());
                let mut slot_by_key: HashMap<(i32, i32), UploadEpisodeSlot> = HashMap::new();
                for slot in init_resp.episodes {
                    slot_by_key.insert((slot.season, slot.episode), slot);
                }
                for ep in &mut cp.episodes {
                    if ep.asset_id.is_none()
                        && !matches!(
                            ep.status,
                            EpisodePipelineStatus::Committed | EpisodePipelineStatus::Skipped
                        )
                    {
                        if let Some(slot) = slot_by_key.get(&(ep.season, ep.episode)) {
                            ep.backend_episode_id = Some(slot.episode_id.clone());
                            ep.asset_id = Some(slot.asset_id.clone());
                            ep.s3_prefix = Some(slot.s3_prefix.clone());
                        }
                    }
                }
            }
            save_cp();
        }
    }

    // 3. Bounded channel for `encode N ‖ checksum + upload N-1` (hard SSD cache cap <= 2 episodes)
    let max_cached = spec.max_cached_episodes.clamp(1, 2);
    let (tx, rx) = mpsc::sync_channel::<CompiledEpisodeOutput>(max_cached);
    let upload_active_flag = Arc::new(AtomicBool::new(false));
    let upload_progress_slot: Arc<Mutex<Option<ActiveUploadProgress>>> = Arc::new(Mutex::new(None));
    let upload_halt_flag = Arc::new(AtomicBool::new(false));

    // Spawn concurrent Upload + Commit worker thread
    let upload_handle = if spec.upload_to_s3 {
        let app_up = app.clone();
        let cp_up = checkpoint_arc.clone();
        let ctrl_up = control.clone();
        let agent_up = agent.clone();
        let spec_up = spec.clone();
        let up_active = upload_active_flag.clone();
        let up_prog = upload_progress_slot.clone();
        let up_halt = upload_halt_flag.clone();

        Some(std::thread::spawn(move || {
            for compiled in rx {
                if ctrl_up.cancel.load(Ordering::SeqCst) || ctrl_up.pause.load(Ordering::SeqCst) {
                    break;
                }
                if up_halt.load(Ordering::SeqCst) {
                    break;
                }

                let ep_idx = compiled.ep_idx;
                let (session_id, asset_id, already_uploaded) = {
                    let mut cp = cp_up.lock().unwrap_or_else(|e| e.into_inner());
                    let sid = cp.session_id.clone();
                    let ep = &mut cp.episodes[ep_idx];
                    ep.status = EpisodePipelineStatus::Uploading;
                    ep.error = None;
                    (
                        sid,
                        ep.asset_id.clone(),
                        ep.uploaded_files.iter().cloned().collect::<HashSet<String>>(),
                    )
                };
                if let Ok(g) = cp_up.lock() {
                    emit_progress_snapshot(app_up.as_ref(), &g, None, None);
                }
                if let Ok(mut g) = cp_up.lock() {
                    g.updated_at = now_iso();
                    let _ = save_checkpoint(&g);
                }

                let res: Result<(), String> = (|| {
                    let mut sid = session_id.ok_or_else(|| "Нет session_id загрузки".to_string())?;
                    let mut aid = asset_id.ok_or_else(|| "Нет asset_id загрузки".to_string())?;

                    let mut manifest_for_commit = compiled.manifest.clone();
                    if spec_up.pack_byterange {
                        if let Ok(packed_files) = repack_episode_dir_if_unpacked(&compiled.work_dir) {
                            if packed_files > 0 {
                                if let Ok(raw_m) = fs::read_to_string(compiled.work_dir.join("manifest.json")) {
                                    if let Ok(updated_m) = serde_json::from_str::<HlsManifest>(&raw_m) {
                                        manifest_for_commit = updated_m;
                                    }
                                }
                                emit_log(
                                    app_up.as_ref(),
                                    &spec_up.job_id,
                                    Some(ep_idx),
                                    "info",
                                    &format!(
                                        "Упакованы сегменты в #EXT-X-BYTERANGE перед загрузкой (обработано дорожек: {packed_files})"
                                    ),
                                );
                            }
                        }
                    }

                    let ordered = collect_ordered_episode_files(&compiled.work_dir)?;
                    let total_local_bytes: u64 = ordered.iter().map(|f| f.size_bytes).sum();
                    emit_log(
                        app_up.as_ref(),
                        &spec_up.job_id,
                        Some(ep_idx),
                        "info",
                        &format!(
                            "Подготовка S3 PUT: {} файлов ({:.1} МБ), потоков: {} (keep-alive + авто-троттлинг)",
                            ordered.len(),
                            total_local_bytes as f64 / (1024.0 * 1024.0),
                            spec_up.upload_concurrency
                        ),
                    );

                    let mut presign_items: Vec<PresignRequestItem> = ordered
                        .iter()
                        .map(|f| PresignRequestItem {
                            asset_id: aid.clone(),
                            relative_key: f.relative_key.clone(),
                            content_type: f.content_type.clone(),
                            size_bytes: f.size_bytes,
                        })
                        .collect();

                    let slots = match presign_files_batched(
                        &agent_up,
                        &spec_up.base_url,
                        &spec_up.auth_token,
                        &sid,
                        &presign_items,
                    ) {
                        Ok(s) => s,
                        Err(err)
                            if err.contains("410")
                                || err.contains("expired")
                                || err.contains("not open")
                                || err.contains("404") =>
                        {
                            // Previous upload session expired or was closed — create a fresh one.
                            emit_log(
                                app_up.as_ref(),
                                &spec_up.job_id,
                                Some(ep_idx),
                                "warn",
                                "Сессия загрузки истекла — создаём новую сессию на бэкенде…",
                            );
                            let ep_meta = &spec_up.episodes[ep_idx];
                            let body = serde_json::json!({
                                "media_item_id": spec_up.media_item_id.trim(),
                                "release_name": spec_up.release_name,
                                "release_group": spec_up.release_group,
                                "container_format": "fmp4",
                                "publish": spec_up.publish,
                                "replace_asset_id": spec_up.replace_asset_id,
                                "episodes": [{
                                    "season": ep_meta.season,
                                    "episode": ep_meta.episode,
                                    "episode_end": ep_meta.episode_end.unwrap_or(0),
                                    "title": ep_meta.title,
                                    "release_name": if ep_meta.release_name.is_empty() { ep_meta.file_name.clone() } else { ep_meta.release_name.clone() },
                                }],
                            });
                            let fresh = init_upload_session(&agent_up, &spec_up.base_url, &spec_up.auth_token, &body)?;
                            let slot = fresh
                                .episodes
                                .first()
                                .ok_or_else(|| "Бэкенд не вернул слот новой сессии загрузки".to_string())?;
                            sid = fresh.session_id;
                            aid = slot.asset_id.clone();
                            if let Ok(mut g) = cp_up.lock() {
                                g.session_id = Some(sid.clone());
                                if let Some(ep) = g.episodes.get_mut(ep_idx) {
                                    ep.backend_episode_id = Some(slot.episode_id.clone());
                                    ep.asset_id = Some(aid.clone());
                                    ep.s3_prefix = Some(slot.s3_prefix.clone());
                                    ep.uploaded_files.clear();
                                }
                                g.updated_at = now_iso();
                                let _ = save_checkpoint(&g);
                            }
                            for it in &mut presign_items {
                                it.asset_id = aid.clone();
                            }
                            presign_files_batched(
                                &agent_up,
                                &spec_up.base_url,
                                &spec_up.auth_token,
                                &sid,
                                &presign_items,
                            )?
                        }
                        Err(err) => return Err(err),
                    };

                    let effective_already_uploaded: HashSet<String> = {
                        if let Ok(g) = cp_up.lock() {
                            g.episodes
                                .get(ep_idx)
                                .map(|e| e.uploaded_files.iter().cloned().collect())
                                .unwrap_or_default()
                        } else {
                            already_uploaded.clone()
                        }
                    };

                    let mut pairs = Vec::with_capacity(ordered.len());
                    for local in ordered {
                        let key = format!("{aid}::{}", local.relative_key);
                        let slot = slots
                            .get(&key)
                            .cloned()
                            .ok_or_else(|| format!("Бэкенд не вернул presign URL для {}", local.relative_key))?;
                        pairs.push((local, slot));
                    }

                    let file_name = manifest_for_commit.source.filename.clone();
                    let last_cp_flush = Arc::new(Mutex::new(Instant::now()));
                    let last_cp_flush_cb = last_cp_flush.clone();
                    let summary = upload_presigned_batch_with_stats(
                        &agent_up,
                        &pairs,
                        &effective_already_uploaded,
                        spec_up.upload_concurrency as usize,
                        &ctrl_up.cancel,
                        |uploaded_key| {
                            if let Ok(mut g) = cp_up.lock() {
                                if let Some(ep) = g.episodes.get_mut(ep_idx) {
                                    if !ep.uploaded_files.iter().any(|k| k == uploaded_key) {
                                        ep.uploaded_files.push(uploaded_key.to_string());
                                    }
                                }
                            }
                        },
                        &mut |files_done, files_total, uploaded_bytes, total_bytes, bps, active_workers| {
                            up_active.store(true, Ordering::SeqCst);
                            if let Ok(mut p) = up_prog.lock() {
                                *p = Some(ActiveUploadProgress {
                                    ep_idx,
                                    file_name: file_name.clone(),
                                    files_done,
                                    files_total,
                                    uploaded_bytes,
                                    total_bytes,
                                    bytes_per_sec: bps,
                                    active_workers,
                                });
                            }
                            if let Ok(g) = cp_up.lock() {
                                emit_progress_snapshot(
                                    app_up.as_ref(),
                                    &g,
                                    None,
                                    up_prog.lock().ok().and_then(|u| u.clone()),
                                );
                            }
                            if let Ok(mut flush_ts) = last_cp_flush_cb.lock() {
                                if flush_ts.elapsed() >= Duration::from_secs(3) {
                                    *flush_ts = Instant::now();
                                    if let Ok(mut g) = cp_up.lock() {
                                        g.updated_at = now_iso();
                                        let _ = save_checkpoint(&g);
                                    }
                                }
                            }
                        },
                    );

                    up_active.store(false, Ordering::SeqCst);
                    if let Ok(mut p) = up_prog.lock() {
                        *p = None;
                    }

                    // Save uploaded file checkpoint
                    if let Ok(mut g) = cp_up.lock() {
                        g.updated_at = now_iso();
                        let _ = save_checkpoint(&g);
                    }

                    if summary.cancelled {
                        return Err("__PAUSED_OR_CANCELLED__".to_string());
                    }
                    if !summary.failed.is_empty() {
                        let first = &summary.failed[0];
                        return Err(format!("Ошибка PUT {}: {}", first.relative_key, first.error));
                    }

                    // Optional pre-commit S3 verify
                    if spec_up.verify_before_commit {
                        emit_log(
                            app_up.as_ref(),
                            &spec_up.job_id,
                            Some(ep_idx),
                            "info",
                            "Проверка загруженных файлов в S3 (HeadObject)…",
                        );
                        let _ = verify_upload_session(
                            &agent_up,
                            &spec_up.base_url,
                            &spec_up.auth_token,
                            &sid,
                            Some(&aid),
                        );
                    }

                    // Commit to backend
                    let commit_body = serde_json::json!([{
                        "asset_id": aid,
                        "manifest": manifest_for_commit,
                    }]);
                    emit_log(
                        app_up.as_ref(),
                        &spec_up.job_id,
                        Some(ep_idx),
                        "info",
                        "Коммит ассета в бэкенд и обновление каталога…",
                    );
                    let _commit_resp = commit_upload_session(
                        &agent_up,
                        &spec_up.base_url,
                        &spec_up.auth_token,
                        &sid,
                        spec_up.publish,
                        commit_body,
                    )?;

                    if !spec_up.keep_local_cache {
                        safe_remove_work_dir(&compiled.work_dir);
                    }
                    Ok(())
                })();

                match res {
                    Ok(()) => {
                        let snapshot = {
                            let mut cp = cp_up.lock().unwrap_or_else(|e| e.into_inner());
                            let ep = &mut cp.episodes[ep_idx];
                            ep.status = EpisodePipelineStatus::Committed;
                            ep.master_key = Some("master.m3u8".to_string());
                            ep.error = None;
                            cp.updated_at = now_iso();
                            let _ = save_checkpoint(&cp);
                            cp.episodes[ep_idx].clone()
                        };
                        emit_log(
                            app_up.as_ref(),
                            &spec_up.job_id,
                            Some(ep_idx),
                            "info",
                            "Серия успешно загружена и опубликована в каталоге!",
                        );
                        emit_episode_finished(app_up.as_ref(), &spec_up.job_id, ep_idx, &snapshot);
                        if let Ok(g) = cp_up.lock() {
                            emit_progress_snapshot(app_up.as_ref(), &g, None, None);
                        }
                    }
                    Err(err) if err == "__PAUSED_OR_CANCELLED__" => {
                        up_halt.store(true, Ordering::SeqCst);
                        break;
                    }
                    Err(err) => {
                        up_halt.store(true, Ordering::SeqCst);
                        let snapshot = {
                            let mut cp = cp_up.lock().unwrap_or_else(|e| e.into_inner());
                            let ep = &mut cp.episodes[ep_idx];
                            ep.status = EpisodePipelineStatus::Failed;
                            ep.error = Some(err.clone());
                            cp.updated_at = now_iso();
                            let _ = save_checkpoint(&cp);
                            cp.episodes[ep_idx].clone()
                        };
                        emit_log(
                            app_up.as_ref(),
                            &spec_up.job_id,
                            Some(ep_idx),
                            "error",
                            &format!("Ошибка загрузки: {err}"),
                        );
                        emit_episode_finished(app_up.as_ref(), &spec_up.job_id, ep_idx, &snapshot);
                    }
                }
            }
        }))
    } else {
        None
    };

    // 4. Encode loop
    let cache_base = spec
        .cache_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| validate_cache_dir(s).ok().map(|_| s))
        .map(PathBuf::from)
        .unwrap_or_else(default_cache_dir)
        .join(&spec.job_id);
    let _ = fs::create_dir_all(&cache_base);

    let mut status = JobRunStatus::Completed;

    for ep_idx in 0..spec.episodes.len() {
        if control.cancel.load(Ordering::SeqCst) {
            status = JobRunStatus::Cancelled;
            break;
        }
        if control.pause.load(Ordering::SeqCst) {
            status = JobRunStatus::Paused;
            break;
        }
        if upload_halt_flag.load(Ordering::SeqCst) {
            status = JobRunStatus::Failed;
            break;
        }

        let should_run = checkpoint_arc
            .lock()
            .map(|cp| {
                matches!(
                    cp.episodes[ep_idx].status,
                    EpisodePipelineStatus::Pending
                        | EpisodePipelineStatus::Encoding
                        | EpisodePipelineStatus::Encoded
                )
            })
            .unwrap_or(false);

        if !should_run {
            continue;
        }

        let ep_spec = &spec.episodes[ep_idx];
        let ep_dir = checkpoint_arc
            .lock()
            .ok()
            .and_then(|cp| cp.episodes[ep_idx].work_dir.clone())
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                cache_base.join(format!("s{:02}e{:03}", ep_spec.season, ep_spec.episode))
            });

        // Check if already encoded on disk from an earlier interrupted run
        let already_encoded = {
            let mut cp = checkpoint_arc.lock().map_err(|_| "Сбой блокировки чекпоинта")?;
            let ep = &mut cp.episodes[ep_idx];
            ep.work_dir = Some(ep_dir.to_string_lossy().into_owned());
            if ep.encoded_done && ep_dir.join("manifest.json").is_file() && ep_dir.join("master.m3u8").is_file() {
                true
            } else {
                ep.status = EpisodePipelineStatus::Encoding;
                ep.error = None;
                false
            }
        };
        save_cp();

        if already_encoded {
            emit_log(
                app.as_ref(),
                &spec.job_id,
                Some(ep_idx),
                "info",
                &format!("Серия {} уже скомпилирована на диске → сразу в очередь загрузки", ep_spec.file_name),
            );
            if !spec.upload_to_s3 {
                let snap = {
                    let mut cp = checkpoint_arc.lock().unwrap_or_else(|e| e.into_inner());
                    cp.episodes[ep_idx].status = EpisodePipelineStatus::Committed;
                    cp.episodes[ep_idx].master_key = Some("master.m3u8".to_string());
                    cp.episodes[ep_idx].clone()
                };
                emit_episode_finished(app.as_ref(), &spec.job_id, ep_idx, &snap);
                continue;
            }
            if send_with_control(&tx, CompiledEpisodeOutput {
                ep_idx,
                work_dir: ep_dir.clone(),
                manifest: serde_json::from_str(
                    &fs::read_to_string(ep_dir.join("manifest.json")).unwrap_or_default(),
                )
                .unwrap_or_else(|_| dummy_manifest_for_resume(ep_spec)),
                max_quality: ep_spec.quality.clone(),
            }, &control) {
                continue;
            } else {
                status = if control.cancel.load(Ordering::SeqCst) {
                    JobRunStatus::Cancelled
                } else {
                    JobRunStatus::Paused
                };
                break;
            }
        }

        let ep_label = format_episode_label(ep_spec.season, ep_spec.episode, ep_spec.episode_end);
        let stage_prefix = if spec.upload_to_s3 {
            format!("Стадия 1/2 ({}/{})", ep_idx + 1, spec.episodes.len())
        } else {
            format!("Компиляция ({}/{})", ep_idx + 1, spec.episodes.len())
        };
        emit_log(
            app.as_ref(),
            &spec.job_id,
            Some(ep_idx),
            "info",
            &format!("{stage_prefix}: {} ({ep_label})", ep_spec.file_name),
        );

        let app_for_progress = app.clone();
        let job_id_clone = spec.job_id.clone();
        let ep_file_name = ep_spec.file_name.clone();
        let ep_season = ep_spec.season;
        let ep_num = ep_spec.episode;

        let on_log = move |level: &str, msg: &str| {
            emit_log(
                app_for_progress.as_ref(),
                &job_id_clone,
                Some(ep_idx),
                level,
                msg,
            );
        };
        let app_for_prog = app.clone();
        let cp_for_prog = checkpoint_arc.clone();
        let up_prog_for_enc = upload_progress_slot.clone();
        let on_progress = move |stage: &str, rung: Option<&str>, pct: f64, fps: f64, speed: f64, bitrate_kbps: f64| {
            let eta_sec = if speed > 0.05 && pct > 0.5 {
                let remaining_ep_est_sec = (1420.0 / speed).max(1.0) * (1.0 - (pct / 100.0).min(0.99));
                Some(remaining_ep_est_sec)
            } else {
                None
            };
            let active = ActiveEpisodeProgress {
                ep_idx,
                file_name: ep_file_name.clone(),
                season: ep_season,
                episode: ep_num,
                stage: stage.to_string(),
                rung: rung.map(str::to_string),
                pct,
                fps,
                speed,
                bitrate_kbps,
                eta_sec,
            };
            if let Ok(cp) = cp_for_prog.lock() {
                emit_progress_snapshot(
                    app_for_prog.as_ref(),
                    &cp,
                    Some(active),
                    up_prog_for_enc.lock().ok().and_then(|u| u.clone()),
                );
            }
        };
        let cp_for_save = checkpoint_arc.clone();
        let on_stage_saved = move |updated_ep: &EpisodeCheckpoint| {
            if let Ok(mut cp) = cp_for_save.lock() {
                if let Some(slot) = cp.episodes.get_mut(updated_ep.ep_idx) {
                    *slot = updated_ep.clone();
                }
                cp.updated_at = now_iso();
                let _ = save_checkpoint(&cp);
            }
        };

        let mut ep_cp_local = checkpoint_arc
            .lock()
            .map(|g| g.episodes[ep_idx].clone())
            .unwrap();

        let compile_res = compile_single_episode(
            &ffmpeg_path,
            &ffprobe_path,
            &spec,
            ep_spec,
            &mut ep_cp_local,
            &ep_dir,
            &control,
            &CompileCallbacks {
                on_log: &on_log,
                on_progress: &on_progress,
                on_stage_saved: &on_stage_saved,
            },
        );

        match compile_res {
            Ok(compiled) => {
                {
                    let mut cp = checkpoint_arc.lock().unwrap_or_else(|e| e.into_inner());
                    let ep = &mut cp.episodes[ep_idx];
                    ep.completed_video_rungs = ep_cp_local.completed_video_rungs;
                    ep.completed_audio_slugs = ep_cp_local.completed_audio_slugs;
                    ep.completed_sub_slugs = ep_cp_local.completed_sub_slugs;
                    ep.scrub_done = ep_cp_local.scrub_done;
                    ep.encoded_done = true;
                    ep.status = EpisodePipelineStatus::Encoded;
                    ep.total_files = compiled.manifest.files.len() + 1; // + manifest.json
                    ep.total_bytes = compiled.manifest.total_size_bytes;
                    ep.error = None;
                    cp.updated_at = now_iso();
                    let _ = save_checkpoint(&cp);
                }

                if !spec.upload_to_s3 {
                    let snap = {
                        let mut cp = checkpoint_arc.lock().unwrap_or_else(|e| e.into_inner());
                        let ep = &mut cp.episodes[ep_idx];
                        ep.status = EpisodePipelineStatus::Committed;
                        ep.master_key = Some("master.m3u8".to_string());
                        if !spec.keep_local_cache {
                            safe_remove_work_dir(&compiled.work_dir);
                        }
                        cp.updated_at = now_iso();
                        let _ = save_checkpoint(&cp);
                        cp.episodes[ep_idx].clone()
                    };
                    emit_log(
                        app.as_ref(),
                        &spec.job_id,
                        Some(ep_idx),
                        "info",
                        "Локальная компиляция завершена (без загрузки в S3).",
                    );
                    emit_episode_finished(app.as_ref(), &spec.job_id, ep_idx, &snap);
                    continue;
                }

                emit_log(
                    app.as_ref(),
                    &spec.job_id,
                    Some(ep_idx),
                    "info",
                    "Компиляция завершена → передано в параллельную очередь S3 PUT.",
                );

                if !send_with_control(&tx, compiled, &control) {
                    status = if control.cancel.load(Ordering::SeqCst) {
                        JobRunStatus::Cancelled
                    } else {
                        JobRunStatus::Paused
                    };
                    break;
                }
            }
            Err(err) if err == "__SKIPPED__" => {
                safe_remove_work_dir(&ep_dir);
                let snap = {
                    let mut cp = checkpoint_arc.lock().unwrap_or_else(|e| e.into_inner());
                    let ep = &mut cp.episodes[ep_idx];
                    ep.status = EpisodePipelineStatus::Skipped;
                    ep.completed_video_rungs.clear();
                    ep.completed_audio_slugs.clear();
                    ep.completed_sub_slugs.clear();
                    ep.scrub_done = false;
                    ep.encoded_done = false;
                    cp.updated_at = now_iso();
                    let _ = save_checkpoint(&cp);
                    cp.episodes[ep_idx].clone()
                };
                emit_log(app.as_ref(), &spec.job_id, Some(ep_idx), "warn", "Серия пропущена администратором.");
                emit_episode_finished(app.as_ref(), &spec.job_id, ep_idx, &snap);
            }
            Err(err) if err == "__PAUSED_OR_CANCELLED__" => {
                {
                    let mut cp = checkpoint_arc.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(slot) = cp.episodes.get_mut(ep_idx) {
                        *slot = ep_cp_local;
                        if slot.status == EpisodePipelineStatus::Encoding {
                            slot.status = EpisodePipelineStatus::Pending;
                        }
                    }
                }
                status = if control.cancel.load(Ordering::SeqCst) {
                    JobRunStatus::Cancelled
                } else {
                    JobRunStatus::Paused
                };
                break;
            }
            Err(err) => {
                // Preserve completed rungs/audio/subtitle stages on disk so «Возобновить с чекпоинта»
                // resumes from the exact failed stage instead of re-encoding already completed rungs.
                let snap = {
                    let mut cp = checkpoint_arc.lock().unwrap_or_else(|e| e.into_inner());
                    let ep = &mut cp.episodes[ep_idx];
                    ep.status = EpisodePipelineStatus::Failed;
                    ep.error = Some(err.clone());
                    cp.updated_at = now_iso();
                    let _ = save_checkpoint(&cp);
                    cp.episodes[ep_idx].clone()
                };
                emit_log(
                    app.as_ref(),
                    &spec.job_id,
                    Some(ep_idx),
                    "error",
                    &format!("Ошибка компиляции: {err}"),
                );
                emit_episode_finished(app.as_ref(), &spec.job_id, ep_idx, &snap);
            }
        }
    }

    // Close encode channel & wait for upload worker to flush remaining queued episodes
    drop(tx);
    if let Some(handle) = upload_handle {
        let _ = handle.join();
    }

    // Check if any episode failed or was paused during upload
    let final_cp = {
        let mut cp = checkpoint_arc.lock().unwrap_or_else(|e| e.into_inner());
        if control.cancel.load(Ordering::SeqCst) {
            cp.status = JobRunStatus::Cancelled;
        } else if control.pause.load(Ordering::SeqCst) {
            cp.status = JobRunStatus::Paused;
        } else if status == JobRunStatus::Completed {
            let any_failed = cp
                .episodes
                .iter()
                .any(|e| e.status == EpisodePipelineStatus::Failed);
            let all_done = cp.episodes.iter().all(|e| {
                matches!(
                    e.status,
                    EpisodePipelineStatus::Committed | EpisodePipelineStatus::Skipped
                )
            });
            cp.status = if any_failed {
                JobRunStatus::Failed
            } else if all_done {
                JobRunStatus::Completed
            } else {
                JobRunStatus::Paused
            };
        } else {
            cp.status = status;
        }
        cp.updated_at = now_iso();
        let _ = save_checkpoint(&cp);
        cp.clone()
    };

    // If cancelled, abort unfinished upload session on backend
    if final_cp.status == JobRunStatus::Cancelled && spec.upload_to_s3 {
        if let Some(ref sid) = final_cp.session_id {
            let _ = super::uploader::abort_upload_session(&agent, &spec.base_url, &spec.auth_token, sid);
        }
    }

    emit_progress_snapshot(app.as_ref(), &final_cp, None, None);
    emit_log(
        app.as_ref(),
        &spec.job_id,
        None,
        if final_cp.status == JobRunStatus::Failed { "error" } else { "info" },
        &format!("Конвейер завершён со статусом: {:?}", final_cp.status),
    );

    Ok(final_cp.status)
}

/// Validate a caller-supplied local SSD cache directory path (absolute, non-root, no `..` or NUL).
pub fn validate_cache_dir(raw: &str) -> Result<(), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err("Некорректный путь локального кэша студии".to_string());
    }
    let p = Path::new(trimmed);
    if !p.is_absolute() {
        return Err("Путь кэша студии должен быть абсолютным".to_string());
    }
    for comp in p.components() {
        if matches!(comp, std::path::Component::ParentDir) {
            return Err("Путь кэша студии не должен содержать '..'".to_string());
        }
    }
    if p.parent().is_none() {
        return Err("Нельзя использовать корневой каталог в качестве кэша студии".to_string());
    }
    Ok(())
}

/// Remove an episode staging work dir only after confirming it is a real episode output dir.
fn safe_remove_work_dir(dir: &Path) {
    let has_marker = dir.join("manifest.json").is_file()
        || dir.join("master.m3u8").is_file()
        || dir.join("checksums.sha256").is_file();
    if !has_marker || dir.parent().is_none() {
        return;
    }
    let _ = fs::remove_dir_all(dir);
}

fn send_with_control(
    tx: &mpsc::SyncSender<CompiledEpisodeOutput>,
    mut item: CompiledEpisodeOutput,
    control: &JobControl,
) -> bool {
    loop {
        if control.cancel.load(Ordering::SeqCst) || control.pause.load(Ordering::SeqCst) {
            return false;
        }
        match tx.try_send(item) {
            Ok(()) => return true,
            Err(mpsc::TrySendError::Full(returned)) => {
                item = returned;
                std::thread::sleep(Duration::from_millis(150));
            }
            Err(mpsc::TrySendError::Disconnected(_)) => return false,
        }
    }
}

fn dummy_manifest_for_resume(ep: &PipelineEpisodeSpec) -> HlsManifest {
    HlsManifest {
        schema_version: 1,
        packager: "seans-studio".to_string(),
        created_at: now_iso(),
        container_format: "fmp4".to_string(),
        duration_ms: 0,
        segment_duration_sec: 4.0,
        master_key: "master.m3u8".to_string(),
        source: ManifestSource {
            filename: ep.file_name.clone(),
            size_bytes: ep.size_bytes,
            video_codec: String::new(),
            pix_fmt: String::new(),
            width: 0,
            height: 0,
            fps: 24.0,
            hdr_kind: HdrKind::Sdr,
        },
        variants: Vec::new(),
        audio_tracks: Vec::new(),
        subtitle_tracks: Vec::new(),
        subtitle_fonts: Vec::new(),
        preview: None,
        checksums_key: None,
        checksums_sha256: None,
        total_size_bytes: 0,
        files: Vec::new(),
    }
}

/// If an already-compiled episode directory on disk still contains hundreds/thousands of
/// individual `.m4s` segment files (e.g. resumed from a pre-byterange checkpoint), pack every
/// `v/*` and `a/*` stage directory into consolidated `#EXT-X-BYTERANGE` chunks and refresh
/// `checksums.sha256` and `manifest.json` so upload starts fast without re-encoding.
pub fn repack_episode_dir_if_unpacked(work_dir: &Path) -> Result<usize, String> {
    let mut packed_stages = 0usize;
    for kind in ["v", "a"] {
        let parent = work_dir.join(kind);
        let Ok(rd) = fs::read_dir(&parent) else {
            continue;
        };
        for ent in rd.flatten() {
            let p = ent.path();
            if !p.is_dir() || !is_completed_hls_stage(&p) {
                continue;
            }
            let m4s_count = fs::read_dir(&p)
                .ok()
                .map(|dir| {
                    dir.flatten()
                        .filter(|e| {
                            e.file_name()
                                .to_str()
                                .map(|n| n.ends_with(".m4s"))
                                .unwrap_or(false)
                        })
                        .count()
                })
                .unwrap_or(0);
            if m4s_count > 1 {
                let _ = pack_hls_stage_byterange(&p, DEFAULT_PACKED_CHUNK_BYTES)?;
                packed_stages += 1;
            }
        }
    }

    if packed_stages == 0 {
        return Ok(0);
    }

    // Rebuild checksums.sha256 and manifest.json against the newly consolidated chunk files.
    let manifest_path = work_dir.join("manifest.json");
    if manifest_path.is_file() {
        if let Ok(raw) = fs::read_to_string(&manifest_path) {
            if let Ok(old) = serde_json::from_str::<HlsManifest>(&raw) {
                let mut variants = old.variants;
                for v in &mut variants {
                    let stage = work_dir.join("v").join(&v.name);
                    if let Ok(st) = dir_segment_stats(&stage) {
                        v.segment_count = st.segment_count;
                        v.total_size_bytes = st.total_bytes;
                    }
                }
                let mut audio_tracks = old.audio_tracks;
                for a in &mut audio_tracks {
                    let stage = work_dir.join("a").join(&a.slug);
                    if let Ok(st) = dir_segment_stats(&stage) {
                        a.segment_count = st.segment_count;
                        a.total_size_bytes = st.total_bytes;
                    }
                }
                let refreshed = finalize_manifest_and_checksums(
                    work_dir,
                    old.source,
                    old.duration_ms,
                    old.segment_duration_sec,
                    variants,
                    audio_tracks,
                    old.subtitle_tracks,
                    old.subtitle_fonts,
                    old.preview,
                )?;
                let bytes = serde_json::to_vec_pretty(&refreshed)
                    .map_err(|e| format!("Ошибка обновления manifest.json: {e}"))?;
                super::manifest::write_atomic(&manifest_path, &bytes)?;
            }
        }
    }

    Ok(packed_stages)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkpoint_serialization_never_writes_auth_token_to_disk() {
        let spec = StudioJobSpec {
            job_id: "job_test_secret".into(),
            media_item_id: "m1".into(),
            media_title: "Test".into(),
            base_url: "https://api.seeans.ru".into(),
            auth_token: "super-secret-jwt-token-never-on-disk".into(),
            release_name: "Test 1080p".into(),
            release_group: "Group".into(),
            publish: true,
            verify_before_commit: true,
            skip_existing_in_s3: true,
            replace_asset_id: None,
            custom_ffmpeg_path: None,
            cache_dir: None,
            keep_local_cache: false,
            upload_to_s3: true,
            video_encoder: "libx264".into(),
            video_profile: VideoProfile::Sdr,
            keep_10bit_hevc: false,
            cpu_preset: "ultrafast".into(),
            segment_duration_sec: 8,
            pack_byterange: true,
            audio_bitrate_kbps: 128,
            encode_concurrency: 1,
            upload_concurrency: 2,
            max_cached_episodes: 1,
            generate_scrub_atlas: true,
            scrub_interval_sec: None,
            scrub_format: "jpg".into(),
            episodes: Vec::new(),
        };
        let cp = JobCheckpoint {
            version: 1,
            job_id: spec.job_id.clone(),
            media_item_id: spec.media_item_id.clone(),
            media_title: spec.media_title.clone(),
            session_id: None,
            status: JobRunStatus::Paused,
            updated_at: now_iso(),
            spec,
            episodes: Vec::new(),
        };
        let serialized = serde_json::to_string_pretty(&cp).unwrap();
        assert!(!serialized.contains("super-secret-jwt-token-never-on-disk"));
        assert!(!serialized.contains("auth_token"));

        assert!(validate_cache_dir("C:\\Temp\\seans-cache").is_ok());
        assert!(validate_cache_dir("relative/path").is_err());
        assert!(validate_cache_dir("C:\\Temp\\..\\Windows").is_err());
        assert!(validate_cache_dir("C:\\").is_err());
    }
}
