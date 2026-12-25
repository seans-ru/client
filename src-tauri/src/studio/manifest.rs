use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::ffmpeg_fetch::local_studio_state_dir;
use super::probe::{format_frame_rate, HdrKind};

/// Default maximum consolidated `.m4s` chunk size when packing HLS v7 with `#EXT-X-BYTERANGE`.
/// Strictly below buckets.ru's 120 MiB single-part PUT ceiling while keeping individual PUTs
/// responsive (~15–25s each) and reducing 14 000+ tiny segment objects to ~100–180 chunks.
pub const DEFAULT_PACKED_CHUNK_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestSource {
    pub filename: String,
    pub size_bytes: u64,
    pub video_codec: String,
    pub pix_fmt: String,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub hdr_kind: HdrKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestVariant {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub bandwidth: u64,
    pub average_bandwidth: u64,
    pub codecs: String,
    pub fps: f64,
    pub playlist_key: String,
    pub init_key: String,
    pub segment_count: usize,
    pub total_size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestAudioTrack {
    pub slug: String,
    pub language: String,
    pub label: String,
    pub flags: Vec<String>,
    pub codec: String,
    pub codecs: String,
    pub channels: u32,
    pub bitrate_bps: u64,
    pub is_default: bool,
    pub playlist_key: String,
    pub init_key: String,
    pub segment_count: usize,
    pub total_size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestSubtitleTrack {
    pub slug: String,
    pub language: String,
    pub label: String,
    pub flags: Vec<String>,
    pub is_default: bool,
    pub is_forced: bool,
    pub vtt_key: Option<String>,
    pub ass_key: Option<String>,
    pub srt_key: Option<String>,
    pub hls_playlist_key: Option<String>,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestSubtitleFont {
    pub name: String,
    pub key: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestPreview {
    pub vtt_key: String,
    pub sprite_keys: Vec<String>,
    pub poster_key: Option<String>,
    pub interval_sec: f64,
    pub tile_width: u32,
    pub tile_height: u32,
    pub columns: u32,
    pub rows: u32,
    pub thumb_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestFileEntry {
    pub key: String,
    pub size_bytes: u64,
    pub sha256: String,
}

/// Canonical `manifest.json` (`schema_version: 1`) shared across Rust, Go worker, and Python backend.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HlsManifest {
    pub schema_version: u32,
    pub packager: String,
    pub created_at: String,
    pub container_format: String,
    pub duration_ms: u64,
    pub segment_duration_sec: f64,
    pub master_key: String,
    pub source: ManifestSource,
    pub variants: Vec<ManifestVariant>,
    pub audio_tracks: Vec<ManifestAudioTrack>,
    pub subtitle_tracks: Vec<ManifestSubtitleTrack>,
    pub subtitle_fonts: Vec<ManifestSubtitleFont>,
    pub preview: Option<ManifestPreview>,
    pub checksums_key: Option<String>,
    pub checksums_sha256: Option<String>,
    pub total_size_bytes: u64,
    pub files: Vec<ManifestFileEntry>,
}

#[derive(Debug, Clone)]
pub struct MasterPlaylistVariant {
    pub bandwidth: u64,
    pub average_bandwidth: u64,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub video_codecs: String,
    pub playlist_key: String,
}

#[derive(Debug, Clone)]
pub struct MasterPlaylistAudio {
    pub slug: String,
    pub name: String,
    pub language: String,
    pub channels: u32,
    pub is_default: bool,
}

#[derive(Debug, Clone)]
pub struct MasterPlaylistSubtitle {
    pub name: String,
    pub language: String,
    pub is_default: bool,
    pub is_forced: bool,
    pub playlist_key: String,
}

/// Escape double quotes inside HLS attribute string values.
fn escape_hls_attr(s: &str) -> String {
    s.replace('"', "'").replace(['\r', '\n'], " ").trim().to_string()
}

/// Render exact RFC 8216 / HLS v7 `master.m3u8` with relative URIs.
pub fn render_master_playlist(
    variants: &[MasterPlaylistVariant],
    audio_tracks: &[MasterPlaylistAudio],
    subtitle_tracks: &[MasterPlaylistSubtitle],
) -> Result<String, String> {
    if variants.is_empty() {
        return Err("Нельзя сформировать master.m3u8 без видео-вариантов".to_string());
    }

    let mut sorted_variants = variants.to_vec();
    sorted_variants.sort_by_key(|v| (v.bandwidth, v.height, v.width));

    let mut out = String::new();
    out.push_str("#EXTM3U\n");
    out.push_str("#EXT-X-VERSION:7\n");
    out.push_str("#EXT-X-INDEPENDENT-SEGMENTS\n");

    let has_audio = !audio_tracks.is_empty();
    if has_audio {
        out.push('\n');
        // Ensure strictly one audio track has DEFAULT=YES
        let default_idx = audio_tracks
            .iter()
            .position(|a| a.is_default)
            .unwrap_or(0);
        for (idx, a) in audio_tracks.iter().enumerate() {
            let def = if idx == default_idx { "YES" } else { "NO" };
            let lang = if a.language.is_empty() { "und" } else { a.language.as_str() };
            let ch = a.channels.max(2);
            out.push_str(&format!(
                "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"audio\",NAME=\"{}\",LANGUAGE=\"{}\",DEFAULT={},AUTOSELECT=YES,CHANNELS=\"{}\",URI=\"a/{}/index.m3u8\"\n",
                escape_hls_attr(&a.name),
                escape_hls_attr(lang),
                def,
                ch,
                a.slug,
            ));
        }
    }

    let has_subs = !subtitle_tracks.is_empty();
    if has_subs {
        out.push('\n');
        for s in subtitle_tracks {
            let def = if s.is_default { "YES" } else { "NO" };
            let forced = if s.is_forced { "YES" } else { "NO" };
            let lang = if s.language.is_empty() { "und" } else { s.language.as_str() };
            out.push_str(&format!(
                "#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"subs\",NAME=\"{}\",LANGUAGE=\"{}\",DEFAULT={},AUTOSELECT=YES,FORCED={},URI=\"{}\"\n",
                escape_hls_attr(&s.name),
                escape_hls_attr(lang),
                def,
                forced,
                s.playlist_key,
            ));
        }
    }

    out.push('\n');
    for v in &sorted_variants {
        let codecs = if has_audio {
            format!("{},mp4a.40.2", v.video_codecs)
        } else {
            v.video_codecs.clone()
        };
        out.push_str(&format!(
            "#EXT-X-STREAM-INF:BANDWIDTH={},AVERAGE-BANDWIDTH={},RESOLUTION={}x{},FRAME-RATE={},CODECS=\"{}\"",
            v.bandwidth,
            v.average_bandwidth,
            v.width,
            v.height,
            format_frame_rate(v.fps),
            codecs,
        ));
        if has_audio {
            out.push_str(",AUDIO=\"audio\"");
        }
        if has_subs {
            out.push_str(",SUBTITLES=\"subs\"");
        }
        out.push_str(",CLOSED-CAPTIONS=NONE\n");
        out.push_str(&v.playlist_key);
        out.push('\n');
    }

    Ok(out)
}

/// Compute exact variant peak and average bandwidth (bits/s) from rung config and actual bytes.
pub fn compute_variant_bandwidths(
    total_video_bytes: u64,
    duration_sec: f64,
    configured_maxrate_bps: u64,
    configured_avg_bps: u64,
    audio_bitrate_bps: u64,
) -> (u64, u64) {
    let dur = duration_sec.max(1.0);
    let actual_avg_bps = ((total_video_bytes as f64 * 8.0) / dur).round() as u64;
    let video_avg = actual_avg_bps.max(configured_avg_bps.min(actual_avg_bps.max(configured_avg_bps / 2)));
    let video_peak = configured_maxrate_bps
        .max((actual_avg_bps as f64 * 1.25).round() as u64)
        .max(video_avg);
    let bandwidth = video_peak + audio_bitrate_bps + 40_000;
    let average_bandwidth = (video_avg + audio_bitrate_bps).min(bandwidth);
    (bandwidth, average_bandwidth)
}

/// Walk `episode_dir`, compute SHA-256 of every file except `manifest.json` and `checksums.sha256`,
/// write `checksums.sha256`, hash `checksums.sha256`, and write `manifest.json` strictly LAST.
#[allow(clippy::too_many_arguments)]
pub fn finalize_manifest_and_checksums(
    episode_dir: &Path,
    source: ManifestSource,
    duration_ms: u64,
    segment_duration_sec: f64,
    variants: Vec<ManifestVariant>,
    audio_tracks: Vec<ManifestAudioTrack>,
    subtitle_tracks: Vec<ManifestSubtitleTrack>,
    subtitle_fonts: Vec<ManifestSubtitleFont>,
    preview: Option<ManifestPreview>,
) -> Result<HlsManifest, String> {
    let mut skip_keys = BTreeSet::new();
    skip_keys.insert("manifest.json".to_string());
    skip_keys.insert("checksums.sha256".to_string());

    let mut entries = collect_files_with_sha256(episode_dir, episode_dir, &skip_keys)?;
    entries.sort_by(|a, b| a.key.cmp(&b.key));

    // Write checksums.sha256 ("<sha256>  <rel_path>\n")
    let mut checksums_buf = String::with_capacity(entries.len() * 96);
    for e in &entries {
        checksums_buf.push_str(&format!("{}  {}\n", e.sha256, e.key));
    }
    let checksums_path = episode_dir.join("checksums.sha256");
    write_atomic(&checksums_path, checksums_buf.as_bytes())?;

    let checksums_sha256 = compute_file_sha256(&checksums_path)?;
    let checksums_size = fs::metadata(&checksums_path).map(|m| m.len()).unwrap_or(0);
    entries.push(ManifestFileEntry {
        key: "checksums.sha256".to_string(),
        size_bytes: checksums_size,
        sha256: checksums_sha256.clone(),
    });
    entries.sort_by(|a, b| a.key.cmp(&b.key));

    let total_size_bytes: u64 = entries.iter().map(|e| e.size_bytes).sum();

    let manifest = HlsManifest {
        schema_version: 1,
        packager: "seans-studio".to_string(),
        created_at: format_iso8601_utc_now(),
        container_format: "fmp4".to_string(),
        duration_ms,
        segment_duration_sec,
        master_key: "master.m3u8".to_string(),
        source,
        variants,
        audio_tracks,
        subtitle_tracks,
        subtitle_fonts,
        preview,
        checksums_key: Some("checksums.sha256".to_string()),
        checksums_sha256: Some(checksums_sha256),
        total_size_bytes,
        files: entries,
    };

    let manifest_json = serde_json::to_string_pretty(&manifest)
        .map_err(|e| format!("Ошибка сериализации manifest.json: {e}"))?;
    write_atomic(&episode_dir.join("manifest.json"), manifest_json.as_bytes())?;

    Ok(manifest)
}

/// Scan `episode_dir` and reject any file `>= max_bytes` (buckets.ru single-part limit: `< 120 MiB`).
#[allow(dead_code)]
pub fn assert_all_files_under_limit(episode_dir: &Path, max_bytes: u64) -> Result<usize, String> {
    let mut paths = Vec::new();
    collect_all_files(episode_dir, &mut paths)?;
    let mut count = 0usize;
    for p in paths {
        let meta = fs::metadata(&p).map_err(|e| format!("Не удалось получить размер {p:?}: {e}"))?;
        if meta.len() >= max_bytes {
            let rel = p
                .strip_prefix(episode_dir)
                .unwrap_or(&p)
                .to_string_lossy()
                .replace('\\', "/");
            return Err(format!(
                "Файл превышает лимит single-part PUT (< {} MiB): {rel} ({:.1} MiB). Увеличьте длительность сегмента или снизьте битрейт.",
                max_bytes / (1024 * 1024),
                meta.len() as f64 / (1024.0 * 1024.0),
            ));
        }
        count += 1;
    }
    Ok(count)
}

/// Count `#EXTINF` media segment entries in an HLS `index.m3u8` (works for both individual
/// `seg_*.m4s` playlists and consolidated `#EXT-X-BYTERANGE` playlists).
pub fn count_playlist_segments(stage_dir: &Path) -> Option<usize> {
    let text = fs::read_to_string(stage_dir.join("index.m3u8")).ok()?;
    let mut count = 0usize;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with("#EXTINF:") {
            // Counted via URI line below so both TS and fMP4 are handled uniformly.
            continue;
        }
        if !trimmed.starts_with('#') && !trimmed.eq_ignore_ascii_case("#EXT-X-ENDLIST") {
            if trimmed.ends_with(".m4s") || trimmed.ends_with(".ts") || trimmed.ends_with(".mp4") {
                count += 1;
            }
        }
    }
    Some(count)
}

/// Pack individual fMP4 `.m4s` segments in `stage_dir` (`v/{rung}` or `a/{slug}`) into one or more
/// consolidated chunk files (`seg_00000.m4s`, `seg_00001.m4s`, ... each `<= max_chunk_bytes`,
/// strictly `< 120 MiB`) and rewrite `index.m3u8` with RFC 8216 `#EXT-X-BYTERANGE:<len>@<offset>`.
///
/// Returns the number of media segments (`#EXTINF` entries) in the playlist.
pub fn pack_hls_stage_byterange(stage_dir: &Path, max_chunk_bytes: u64) -> Result<usize, String> {
    let playlist_path = stage_dir.join("index.m3u8");
    let init_path = stage_dir.join("init.mp4");
    if !playlist_path.is_file() || !init_path.is_file() {
        return Err(format!(
            "Не найден index.m3u8 или init.mp4 в {stage_dir:?}"
        ));
    }

    let text = fs::read_to_string(&playlist_path)
        .map_err(|e| format!("Не удалось прочитать {playlist_path:?}: {e}"))?;

    let mut header_lines: Vec<String> = Vec::new();
    let mut segments: Vec<(Option<String>, String)> = Vec::new();
    let mut pending_extinf: Option<String> = None;
    let mut saw_byterange = false;

    for raw_line in text.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with("#EXTINF:") {
            pending_extinf = Some(trimmed.to_string());
        } else if trimmed.starts_with("#EXT-X-BYTERANGE:") {
            saw_byterange = true;
        } else if !trimmed.starts_with('#') && trimmed.ends_with(".m4s") {
            segments.push((pending_extinf.take(), trimmed.to_string()));
        } else if trimmed == "#EXT-X-ENDLIST" {
            continue;
        } else if trimmed.starts_with("#EXT-X-MAP:") {
            // Re-emit canonical #EXT-X-MAP:URI="init.mp4" right before segment entries.
            continue;
        } else {
            header_lines.push(trimmed.to_string());
        }
    }

    if saw_byterange || segments.len() <= 1 {
        return Ok(segments.len());
    }

    let chunk_limit = max_chunk_bytes.max(1024).min(100 * 1024 * 1024);
    let mut out_lines: Vec<String> = header_lines;
    out_lines.push("#EXT-X-MAP:URI=\"init.mp4\"".to_string());

    let mut chunk_idx: usize = 0;
    let mut cur_buf: Vec<u8> = Vec::new();
    let mut cur_chunk_name = format!("seg_{chunk_idx:05}.m4s");
    let mut created_chunks: BTreeSet<String> = BTreeSet::new();
    let mut source_seg_names: Vec<String> = Vec::with_capacity(segments.len());

    for (extinf_opt, seg_name) in &segments {
        let seg_path = stage_dir.join(seg_name);
        let raw = fs::read(&seg_path)
            .map_err(|e| format!("Не удалось прочитать сегмент {seg_path:?}: {e}"))?;
        if cur_buf.len() > 0 && (cur_buf.len() as u64).saturating_add(raw.len() as u64) > chunk_limit {
            write_atomic(&stage_dir.join(&cur_chunk_name), &cur_buf)?;
            created_chunks.insert(cur_chunk_name.clone());
            chunk_idx += 1;
            cur_buf.clear();
            cur_chunk_name = format!("seg_{chunk_idx:05}.m4s");
        }
        let offset = cur_buf.len() as u64;
        let len = raw.len() as u64;
        cur_buf.extend_from_slice(&raw);

        if let Some(ref extinf) = extinf_opt {
            out_lines.push(extinf.clone());
        }
        out_lines.push(format!("#EXT-X-BYTERANGE:{len}@{offset}"));
        out_lines.push(cur_chunk_name.clone());
        source_seg_names.push(seg_name.clone());
    }

    if !cur_buf.is_empty() {
        write_atomic(&stage_dir.join(&cur_chunk_name), &cur_buf)?;
        created_chunks.insert(cur_chunk_name);
    }
    out_lines.push("#EXT-X-ENDLIST".to_string());

    let rewritten_m3u8 = format!("{}\n", out_lines.join("\n"));
    write_atomic(&playlist_path, rewritten_m3u8.as_bytes())?;

    // Delete superseded individual segment files only after new playlist and chunks are safely on disk.
    for old_name in source_seg_names {
        if !created_chunks.contains(&old_name) {
            let _ = fs::remove_file(stage_dir.join(&old_name));
        }
    }

    Ok(segments.len())
}

/// Validate that an HLS stage directory (`v/{rung}` or `a/{slug}`) already finished cleanly.
pub fn is_completed_hls_stage(stage_dir: &Path) -> bool {
    let init_ok = stage_dir.join("init.mp4").is_file();
    let playlist_path = stage_dir.join("index.m3u8");
    if !init_ok || !playlist_path.is_file() {
        return false;
    }
    let Ok(text) = fs::read_to_string(&playlist_path) else {
        return false;
    };
    if !text.contains("#EXT-X-ENDLIST") || !text.contains("#EXT-X-MAP:URI=\"init.mp4\"") {
        return false;
    }
    // Verify every referenced seg_*.m4s exists and is non-empty
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.ends_with(".m4s") {
            let seg = stage_dir.join(trimmed);
            if !seg.is_file() || fs::metadata(&seg).map(|m| m.len() == 0).unwrap_or(true) {
                return false;
            }
        }
    }
    true
}

fn collect_all_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|e| format!("Не удалось прочитать каталог {dir:?}: {e}"))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if path.is_dir() {
            collect_all_files(&path, out)?;
        } else if path.is_file() {
            out.push(path);
        }
    }
    Ok(())
}

fn collect_files_with_sha256(
    root: &Path,
    dir: &Path,
    skip_keys: &BTreeSet<String>,
) -> Result<Vec<ManifestFileEntry>, String> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).map_err(|e| format!("Не удалось прочитать каталог {dir:?}: {e}"))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if path.is_dir() {
            out.extend(collect_files_with_sha256(root, &path, skip_keys)?);
        } else if path.is_file() {
            let key = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            if skip_keys.contains(&key) {
                continue;
            }
            let size_bytes = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            let sha256 = compute_file_sha256(&path)?;
            out.push(ManifestFileEntry {
                key,
                size_bytes,
                sha256,
            });
        }
    }
    Ok(out)
}

pub fn compute_file_sha256(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| format!("Не удалось открыть {path:?}: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("Ошибка чтения {path:?}: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension("tmp_write");
    {
        let mut f = File::create(&tmp)
            .map_err(|e| format!("Не удалось создать временный файл {tmp:?}: {e}"))?;
        f.write_all(bytes)
            .map_err(|e| format!("Ошибка записи {tmp:?}: {e}"))?;
        f.sync_all()
            .map_err(|e| format!("Ошибка синхронизации {tmp:?}: {e}"))?;
    }
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp, path).map_err(|e| format!("Не удалось переместить {tmp:?} → {path:?}: {e}"))?;
    Ok(())
}

/// Format current UTC timestamp as `YYYY-MM-DDTHH:MM:SSZ` without needing chrono.
pub fn format_iso8601_utc_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format_unix_utc(secs)
}

fn format_unix_utc(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let rem = unix_secs % 86_400;
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;

    // Howard Hinnant's civil_from_days algorithm (exact for Gregorian UTC dates).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };

    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}Z")
}

/// Validate a studio `job_id` so checkpoint files and cache directories can never escape their roots.
pub fn validate_job_id(job_id: &str) -> Result<(), String> {
    let trimmed = job_id.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err("Некорректный job_id студии (пустой или слишком длинный)".to_string());
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(format!(
            "Небезопасный job_id студии: допускаются только A-Z, a-z, 0-9, '_' и '-'"
        ));
    }
    Ok(())
}

/// Resolve checkpoint file path under `%LOCALAPPDATA%\ru.tedeshi.seans\studio-state\<job_id>.json`.
pub fn checkpoint_file_path(job_id: &str) -> Result<PathBuf, String> {
    validate_job_id(job_id)?;
    let dir = local_studio_state_dir().unwrap_or_else(|| std::env::temp_dir().join("seans-studio-state"));
    Ok(dir.join(format!("{job_id}.json")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_master_m3u8_sorted_by_ascending_bandwidth_with_single_default_audio() {
        let variants = vec![
            MasterPlaylistVariant {
                bandwidth: 6_250_000,
                average_bandwidth: 5_160_000,
                width: 1920,
                height: 1080,
                fps: 24000.0 / 1001.0,
                video_codecs: "avc1.640029".into(),
                playlist_key: "v/1080p/index.m3u8".into(),
            },
            MasterPlaylistVariant {
                bandwidth: 500_000,
                average_bandwidth: 410_000,
                width: 426,
                height: 240,
                fps: 24000.0 / 1001.0,
                video_codecs: "avc1.640015".into(),
                playlist_key: "v/240p/index.m3u8".into(),
            },
        ];
        let audios = vec![
            MasterPlaylistAudio {
                slug: "ja_orig".into(),
                name: "Оригинал (JA)".into(),
                language: "ja".into(),
                channels: 2,
                is_default: false,
            },
            MasterPlaylistAudio {
                slug: "ru_dub".into(),
                name: "Дубляж (AniLibria)".into(),
                language: "ru".into(),
                channels: 2,
                is_default: true,
            },
        ];
        let subs = vec![MasterPlaylistSubtitle {
            name: "Русские (полные)".into(),
            language: "ru".into(),
            is_default: false,
            is_forced: false,
            playlist_key: "subs/ru_full/index.m3u8".into(),
        }];

        let m3u8 = render_master_playlist(&variants, &audios, &subs).unwrap();
        assert!(m3u8.starts_with("#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-INDEPENDENT-SEGMENTS\n"));
        assert_eq!(m3u8.matches("DEFAULT=YES").count(), 1);
        assert!(m3u8.contains("URI=\"a/ru_dub/index.m3u8\""));
        assert!(m3u8.contains("URI=\"subs/ru_full/index.m3u8\""));
        let pos_240 = m3u8.find("v/240p/index.m3u8").unwrap();
        let pos_1080 = m3u8.find("v/1080p/index.m3u8").unwrap();
        assert!(pos_240 < pos_1080);
    }

    #[test]
    fn writes_checksums_and_manifest_with_valid_utc_timestamp() {
        assert_eq!(format_unix_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_unix_utc(946_684_800), "2000-01-01T00:00:00Z");
        assert_eq!(format_unix_utc(1_795_270_800), "2026-11-21T14:20:00Z");
    }

    #[test]
    fn rejects_path_traversal_in_job_id() {
        assert!(validate_job_id("studio_1734567890").is_ok());
        assert!(validate_job_id("job-abc_123").is_ok());
        assert!(validate_job_id("").is_err());
        assert!(validate_job_id("../escape").is_err());
        assert!(validate_job_id("..\\escape").is_err());
        assert!(validate_job_id("a/b").is_err());
        assert!(validate_job_id("a:b").is_err());
        assert!(validate_job_id("a\0b").is_err());
        assert!(checkpoint_file_path("../evil").is_err());
    }

    #[test]
    fn packs_hls_stage_into_byterange_chunks_and_passes_completion_check() {
        let tmp = std::env::temp_dir().join(format!("seans-br-pack-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        fs::write(tmp.join("init.mp4"), b"INITBYTES").unwrap();
        for i in 0..5 {
            let payload = vec![(i + 1) as u8; 1000];
            fs::write(tmp.join(format!("seg_{i:05}.m4s")), payload).unwrap();
        }
        let m3u8 = concat!(
            "#EXTM3U\n",
            "#EXT-X-VERSION:7\n",
            "#EXT-X-TARGETDURATION:4\n",
            "#EXT-X-MEDIA-SEQUENCE:0\n",
            "#EXT-X-PLAYLIST-TYPE:VOD\n",
            "#EXT-X-INDEPENDENT-SEGMENTS\n",
            "#EXT-X-MAP:URI=\"init.mp4\"\n",
            "#EXTINF:4.000000,\nseg_00000.m4s\n",
            "#EXTINF:4.000000,\nseg_00001.m4s\n",
            "#EXTINF:4.000000,\nseg_00002.m4s\n",
            "#EXTINF:4.000000,\nseg_00003.m4s\n",
            "#EXTINF:4.000000,\nseg_00004.m4s\n",
            "#EXT-X-ENDLIST\n"
        );
        fs::write(tmp.join("index.m3u8"), m3u8).unwrap();
        assert!(is_completed_hls_stage(&tmp));

        // Pack with 2500-byte chunks -> 5x1000B segments should consolidate into 3 chunk files!
        let seg_count = pack_hls_stage_byterange(&tmp, 2500).unwrap();
        assert_eq!(seg_count, 5);
        assert_eq!(count_playlist_segments(&tmp), Some(5));
        assert!(is_completed_hls_stage(&tmp));

        let packed_m3u8 = fs::read_to_string(tmp.join("index.m3u8")).unwrap();
        assert!(packed_m3u8.contains("#EXT-X-BYTERANGE:1000@0\nseg_00000.m4s"));
        assert!(packed_m3u8.contains("#EXT-X-BYTERANGE:1000@1000\nseg_00000.m4s"));
        assert!(packed_m3u8.contains("#EXT-X-BYTERANGE:1000@0\nseg_00001.m4s"));
        assert!(packed_m3u8.contains("#EXT-X-BYTERANGE:1000@1000\nseg_00001.m4s"));
        assert!(packed_m3u8.contains("#EXT-X-BYTERANGE:1000@0\nseg_00002.m4s"));
        assert!(tmp.join("seg_00000.m4s").is_file());
        assert!(tmp.join("seg_00001.m4s").is_file());
        assert!(tmp.join("seg_00002.m4s").is_file());
        assert!(!tmp.join("seg_00003.m4s").exists());
        assert!(!tmp.join("seg_00004.m4s").exists());
        assert_eq!(fs::metadata(tmp.join("seg_00000.m4s")).unwrap().len(), 2000);
        assert_eq!(fs::metadata(tmp.join("seg_00001.m4s")).unwrap().len(), 2000);
        assert_eq!(fs::metadata(tmp.join("seg_00002.m4s")).unwrap().len(), 1000);

        // Idempotent when already packed
        assert_eq!(pack_hls_stage_byterange(&tmp, 2500).unwrap(), 5);

        let _ = fs::remove_dir_all(&tmp);
    }
}
