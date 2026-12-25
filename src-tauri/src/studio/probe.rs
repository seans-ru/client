use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use super::ffmpeg_fetch::configure_no_window;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HdrKind {
    Sdr,
    Hdr10,
    Hlg,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbeVideoStream {
    pub index: usize,
    pub codec_name: String,
    pub profile: Option<String>,
    pub level: Option<i32>,
    pub width: u32,
    pub height: u32,
    pub r_frame_rate: String,
    pub avg_frame_rate: String,
    pub fps: f64,
    pub is_vfr: bool,
    pub suggested_cfr: String,
    pub sample_aspect_ratio: String,
    pub sar_num: u32,
    pub sar_den: u32,
    pub dar: f64,
    pub pix_fmt: String,
    pub is_10bit: bool,
    pub color_space: Option<String>,
    pub color_transfer: Option<String>,
    pub color_primaries: Option<String>,
    pub color_range: Option<String>,
    pub hdr_kind: HdrKind,
    pub bitrate: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbeAudioStream {
    /// Container-absolute stream index from ffprobe (e.g. `0:v`, `1:a`, `2:a`).
    pub index: usize,
    /// 0-based audio-only ordinal required by FFmpeg `-map 0:a:{type_index}`.
    #[serde(default)]
    pub type_index: usize,
    pub codec_name: String,
    pub channels: u32,
    pub channel_layout: Option<String>,
    pub sample_rate: u32,
    pub language: String,
    pub title: String,
    pub bitrate: Option<u64>,
    pub is_default: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbeSubtitleStream {
    /// Container-absolute stream index from ffprobe (e.g. `3:s`).
    pub index: usize,
    /// 0-based subtitle-only ordinal required by FFmpeg `-map 0:s:{type_index}`.
    #[serde(default)]
    pub type_index: usize,
    pub codec_name: String,
    pub language: String,
    pub title: String,
    pub is_default: bool,
    pub is_forced: bool,
    pub is_bitmap: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbeAttachmentStream {
    pub index: usize,
    pub filename: String,
    pub mimetype: String,
    pub size_bytes: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbeChapter {
    pub start_sec: f64,
    pub end_sec: f64,
    pub title: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbeResult {
    pub path: String,
    pub duration_sec: f64,
    pub size_bytes: u64,
    pub container_name: String,
    pub bitrate: Option<u64>,
    pub video_streams: Vec<ProbeVideoStream>,
    pub audio_streams: Vec<ProbeAudioStream>,
    pub subtitle_streams: Vec<ProbeSubtitleStream>,
    pub attachments: Vec<ProbeAttachmentStream>,
    pub chapters: Vec<ProbeChapter>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InitSegmentInfo {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub pix_fmt: String,
    pub codec_name: String,
    pub codec_tag: String,
    pub rfc6381_codec: String,
}

/// Validate an input media file path against NUL bytes, Windows device paths/names, and non-files.
pub fn validate_input_file_path(input_path: &Path) -> Result<(), String> {
    let raw = input_path.to_string_lossy();
    if raw.trim().is_empty() || raw.contains('\0') {
        return Err("Некорректный путь к исходному файлу".to_string());
    }
    let normalized = raw.replace('/', "\\");
    if normalized.starts_with("\\\\.\\") || normalized.starts_with("\\\\?\\") {
        return Err(format!("Запрещён путь к устройству Windows: {raw}"));
    }
    for comp in input_path.components() {
        if let std::path::Component::Normal(os) = comp {
            if let Some(seg) = os.to_str() {
                if is_windows_reserved_name(seg) {
                    return Err(format!("Зарезервированное имя устройства Windows в пути: {seg}"));
                }
            }
        }
    }
    if !input_path.is_file() {
        return Err(format!("Файл не найден: {}", input_path.display()));
    }
    Ok(())
}

pub fn is_windows_reserved_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    matches!(
        stem.as_str(),
        "con"
            | "prn"
            | "aux"
            | "nul"
            | "com1"
            | "com2"
            | "com3"
            | "com4"
            | "com5"
            | "com6"
            | "com7"
            | "com8"
            | "com9"
            | "lpt1"
            | "lpt2"
            | "lpt3"
            | "lpt4"
            | "lpt5"
            | "lpt6"
            | "lpt7"
            | "lpt8"
            | "lpt9"
    )
}

/// Run full `ffprobe` inspection plus a 25-second VFR packet timing check.
pub fn probe_source(ffprobe_path: &Path, input_path: &Path) -> Result<ProbeResult, String> {
    validate_input_file_path(input_path)?;
    let size_bytes = fs::metadata(input_path)
        .map_err(|e| format!("Не удалось прочитать размер файла: {e}"))?
        .len();

    let mut cmd = Command::new(ffprobe_path);
    cmd.args([
        "-v",
        "error",
        "-print_format",
        "json",
        "-show_format",
        "-show_streams",
        "-show_chapters",
    ])
    .arg(input_path)
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    configure_no_window(&mut cmd);

    let output = cmd
        .output()
        .map_err(|e| format!("Ошибка запуска ffprobe: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "ffprobe завершился с ошибкой: {}",
            stderr.trim().chars().take(300).collect::<String>()
        ));
    }

    let json_str = String::from_utf8_lossy(&output.stdout);
    let mut parsed = parse_ffprobe_json(&json_str, &input_path.to_string_lossy(), size_bytes)?;

    // Optional VFR packet timing check on first 25s of v:0.
    if let Some(v0) = parsed.video_streams.first_mut() {
        if let Ok(pkt_json) = probe_vfr_packets(ffprobe_path, input_path) {
            let (pkt_vfr, median_fps) = detect_vfr_from_packets_json(&pkt_json);
            if pkt_vfr {
                v0.is_vfr = true;
            }
            if let Some(fps) = median_fps {
                if fps > 1.0 && (fps - v0.fps).abs() / v0.fps.max(1.0) > 0.015 {
                    v0.is_vfr = true;
                }
            }
            v0.suggested_cfr = suggest_cfr_rational(v0.fps, v0.is_vfr);
        }
    }

    Ok(parsed)
}

fn probe_vfr_packets(ffprobe_path: &Path, input_path: &Path) -> Result<String, String> {
    let mut cmd = Command::new(ffprobe_path);
    cmd.args([
        "-v",
        "error",
        "-select_streams",
        "v:0",
        "-read_intervals",
        "%+25",
        "-show_entries",
        "packet=pts_time,duration_time",
        "-print_format",
        "json",
    ])
    .arg(input_path)
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    configure_no_window(&mut cmd);

    let out = cmd.output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err("ffprobe packet check failed".to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Run post-probe on an encoded `init.mp4` to derive exact RFC 6381 `CODECS` & `RESOLUTION`.
/// Probes `concat:init.mp4|seg_00000.m4s` when `seg_00000.m4s` exists because ffprobe on a
/// bare fragmented MP4 `init.mp4` often returns bogus `r_frame_rate=24000/1` and omits `profile`/`level`.
pub fn probe_init_segment(ffprobe_path: &Path, init_mp4: &Path) -> Result<InitSegmentInfo, String> {
    let seg0 = init_mp4.parent().map(|p| p.join("seg_00000.m4s"));
    if let Some(seg0_path) = seg0.filter(|p| p.is_file()) {
        let concat_arg = format!(
            "concat:{}|{}",
            init_mp4.to_string_lossy().replace('\\', "/"),
            seg0_path.to_string_lossy().replace('\\', "/")
        );
        if let Ok(info) = run_init_ffprobe(ffprobe_path, &concat_arg, true) {
            if info.width > 0 && info.height > 0 && info.fps > 0.0 && info.fps < 240.0 {
                return Ok(info);
            }
        }
    }
    let mut info = run_init_ffprobe(ffprobe_path, &init_mp4.to_string_lossy(), false)?;
    if !info.fps.is_finite() || info.fps <= 0.0 || info.fps >= 240.0 {
        info.fps = 24.0;
    }
    Ok(info)
}

/// Post-probe a compiled HLS rung directory with a known source CFR fallback fps.
pub fn probe_init_segment_in_dir(
    ffprobe_path: &Path,
    rung_dir: &Path,
    fallback_fps: f64,
) -> Result<InitSegmentInfo, String> {
    let mut info = probe_init_segment(ffprobe_path, &rung_dir.join("init.mp4"))?;
    if !info.fps.is_finite() || info.fps <= 0.0 || info.fps >= 240.0 {
        info.fps = if fallback_fps.is_finite() && fallback_fps > 0.0 && fallback_fps < 240.0 {
            fallback_fps
        } else {
            24.0
        };
    }
    Ok(info)
}

fn run_init_ffprobe(
    ffprobe_path: &Path,
    target: &str,
    needs_concat_proto: bool,
) -> Result<InitSegmentInfo, String> {
    let mut cmd = Command::new(ffprobe_path);
    cmd.args(["-v", "error"]);
    if needs_concat_proto {
        cmd.args(["-protocol_whitelist", "file,pipe,crypto,data,concat"]);
    }
    cmd.args([
        "-print_format",
        "json",
        "-show_entries",
        "stream=codec_type,codec_name,profile,level,codec_tag_string,width,height,r_frame_rate,avg_frame_rate,pix_fmt,channels,sample_rate,color_space,color_transfer,color_primaries",
    ])
    .arg(target)
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    configure_no_window(&mut cmd);

    let output = cmd
        .output()
        .map_err(|e| format!("Ошибка ffprobe init.mp4: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "ffprobe init.mp4 вернул ошибку: {}",
            stderr.trim().chars().take(240).collect::<String>()
        ));
    }

    parse_init_probe_json(&String::from_utf8_lossy(&output.stdout))
}

pub fn parse_init_probe_json(json_str: &str) -> Result<InitSegmentInfo, String> {
    let root: serde_json::Value =
        serde_json::from_str(json_str).map_err(|e| format!("Некорректный JSON ffprobe init.mp4: {e}"))?;
    let streams = root
        .get("streams")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "ffprobe init.mp4 не вернул streams".to_string())?;

    let v = streams
        .iter()
        .find(|s| s.get("codec_type").and_then(|x| x.as_str()) == Some("video"))
        .ok_or_else(|| "В init.mp4 не найден видеопоток".to_string())?;

    let codec_name = v.get("codec_name").and_then(|x| x.as_str()).unwrap_or("h264").to_string();
    let profile = v.get("profile").and_then(|x| x.as_str()).unwrap_or("");
    let level = v.get("level").and_then(|x| x.as_i64()).unwrap_or(0) as i32;
    let codec_tag = v.get("codec_tag_string").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let width = v.get("width").and_then(|x| x.as_u64()).unwrap_or(0) as u32;
    let height = v.get("height").and_then(|x| x.as_u64()).unwrap_or(0) as u32;
    let pix_fmt = v.get("pix_fmt").and_then(|x| x.as_str()).unwrap_or("yuv420p").to_string();
    let r_fps = v.get("r_frame_rate").and_then(|x| x.as_str()).unwrap_or("");
    let avg_fps = v.get("avg_frame_rate").and_then(|x| x.as_str()).unwrap_or("");
    let parsed_avg = parse_frame_rate(avg_fps).filter(|&f| f > 0.0 && f < 240.0);
    let parsed_r = parse_frame_rate(r_fps).filter(|&f| f > 0.0 && f < 240.0);
    let fps = parsed_avg.or(parsed_r).unwrap_or(24.0);

    let rfc6381_codec = build_rfc6381_video_codec(&codec_name, profile, level);

    Ok(InitSegmentInfo {
        width,
        height,
        fps,
        pix_fmt,
        codec_name,
        codec_tag,
        rfc6381_codec,
    })
}

/// Compute exact RFC 6381 codec string for H.264 (`avc1.xxxxxx`) or HEVC (`hvc1.x.x.Lxxx.b0`).
pub fn build_rfc6381_video_codec(codec_name: &str, profile: &str, level: i32) -> String {
    let lower = codec_name.to_ascii_lowercase();
    let prof_lower = profile.to_ascii_lowercase();
    if lower == "hevc" || lower == "h265" || lower == "hvc1" {
        let (prof_space, prof_idc, compat, constraints) = if prof_lower.contains("10") {
            (0u8, 2u8, "00000004", "b0")
        } else if prof_lower.contains("still") || prof_lower.contains("picture") {
            (0u8, 3u8, "00000008", "b0")
        } else {
            // Main profile
            (0u8, 1u8, "00000006", "b0")
        };
        let level_idc = if level > 0 {
            level
        } else if prof_idc == 2 {
            153 // 5.1 default for 10-bit
        } else {
            123 // 4.1 default for main
        };
        return format!("hvc1.{prof_space}.{prof_idc}.{compat}.L{level_idc}.{constraints}");
    }

    // H.264 / AVC
    let (profile_idc, constraints): (u8, u8) = if prof_lower.contains("baseline") {
        (0x42, 0x00)
    } else if prof_lower.contains("main") && !prof_lower.contains("high") {
        (0x4D, 0x40)
    } else if prof_lower.contains("high 10") {
        (0x6E, 0x00)
    } else if prof_lower.contains("4:4:4") || prof_lower.contains("444") {
        (0xF4, 0x00)
    } else {
        // High profile (0x64, constraint_set3_flag=0)
        (0x64, 0x00)
    };

    let level_idc = if level > 0 {
        (level as u8) & 0xFF
    } else {
        0x28 // default 4.0
    };
    format!("avc1.{profile_idc:02x}{constraints:02x}{level_idc:02x}")
}

/// Format FRAME-RATE for `#EXT-X-STREAM-INF` with 3 decimal digits (`23.976`, `24.000`, `60.000`).
pub fn format_frame_rate(fps: f64) -> String {
    let safe = if fps.is_finite() && fps > 0.0 { fps } else { 24.0 };
    format!("{safe:.3}")
}

/// Parse `ffprobe` packet timing JSON to detect real variable frame rate (VFR).
pub fn detect_vfr_from_packets_json(json_str: &str) -> (bool, Option<f64>) {
    let Ok(root) = serde_json::from_str::<serde_json::Value>(json_str) else {
        return (false, None);
    };
    let Some(packets) = root.get("packets").and_then(|v| v.as_array()) else {
        return (false, None);
    };
    let mut durations = Vec::new();
    let mut pts_list = Vec::new();
    for p in packets {
        if let Some(pts) = p
            .get("pts_time")
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<f64>().ok())
        {
            pts_list.push(pts);
        }
        if let Some(dur) = p
            .get("duration_time")
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<f64>().ok())
        {
            if dur > 0.0 && dur < 2.0 {
                durations.push(dur);
            }
        }
    }

    if pts_list.len() < 2 && durations.len() < 2 {
        return (false, None);
    }

    // Derive durations from consecutive PTS if duration_time is missing (common in MKV/MP4).
    if durations.is_empty() && pts_list.len() >= 3 {
        for w in pts_list.windows(2) {
            let dt = w[1] - w[0];
            if dt > 0.0005 && dt < 2.0 {
                durations.push(dt);
            }
        }
    }

    if durations.len() < 2 {
        return (false, None);
    }

    durations.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let median = durations[durations.len() / 2];
    if median <= 0.0 {
        return (false, None);
    }

    let outliers = durations
        .iter()
        .filter(|d| ((**d - median).abs() / median) > 0.05)
        .count();
    let is_vfr = (outliers as f64 / durations.len() as f64) > 0.02;
    let median_fps = if median > 0.0 { Some(1.0 / median) } else { None };
    (is_vfr, median_fps)
}

/// Parse rational `"24000/1001"` or `"24/1"` into `f64`.
pub fn parse_frame_rate(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "0/0" || trimmed.eq_ignore_ascii_case("n/a") {
        return None;
    }
    if let Some((n, d)) = trimmed.split_once('/') {
        let num: f64 = n.trim().parse().ok()?;
        let den: f64 = d.trim().parse().ok()?;
        if den <= 0.0 || num <= 0.0 {
            return None;
        }
        return Some(num / den);
    }
    let val: f64 = trimmed.parse().ok()?;
    if val > 0.0 { Some(val) } else { None }
}

/// Pick a clean FFmpeg CFR rational string from `{24000/1001, 24, 25, 30000/1001, 30, 50, 60}`.
pub fn suggest_cfr_rational(fps: f64, is_vfr: bool) -> String {
    let standard: &[(f64, &str)] = &[
        (24000.0 / 1001.0, "24000/1001"),
        (24.0, "24"),
        (25.0, "25"),
        (30000.0 / 1001.0, "30000/1001"),
        (30.0, "30"),
        (50.0, "50"),
        (60.0, "60"),
    ];
    let mut best = standard[0];
    let mut best_diff = (fps - best.0).abs();
    for candidate in &standard[1..] {
        let diff = (fps - candidate.0).abs();
        if diff < best_diff {
            best = *candidate;
            best_diff = diff;
        }
    }
    if best_diff / best.0 < 0.04 {
        return best.1.to_string();
    }
    let rounded = fps.round().clamp(12.0, 60.0) as u32;
    if is_vfr || (fps - rounded as f64).abs() < 0.05 {
        rounded.to_string()
    } else {
        format!("{}/1000", (fps * 1000.0).round() as u64)
    }
}

pub fn parse_sar(raw: Option<&str>) -> (u32, u32) {
    let Some(s) = raw.map(str::trim) else {
        return (1, 1);
    };
    if s.is_empty() || s == "N/A" || s == "0:1" || s == "0/1" {
        return (1, 1);
    }
    let sep = if s.contains(':') { ':' } else { '/' };
    if let Some((n, d)) = s.split_once(sep) {
        if let (Ok(num), Ok(den)) = (n.trim().parse::<u32>(), d.trim().parse::<u32>()) {
            if num > 0 && den > 0 {
                return (num, den);
            }
        }
    }
    (1, 1)
}

/// Compute effective display aspect ratio (DAR) from coded dimensions and SAR.
pub fn compute_dar(width: u32, height: u32, sar_num: u32, sar_den: u32) -> f64 {
    if width == 0 || height == 0 || sar_den == 0 {
        return 16.0 / 9.0;
    }
    let sn = if sar_num == 0 { 1 } else { sar_num };
    (width as f64 * sn as f64) / (height as f64 * sar_den as f64)
}

/// Compute exact even `(W, H)` for a target height honoring anamorphic SAR.
pub fn compute_rung_dimensions(
    src_w: u32,
    src_h: u32,
    sar_num: u32,
    sar_den: u32,
    target_h: u32,
) -> (u32, u32) {
    let h = if target_h % 2 == 0 { target_h.max(2) } else { (target_h + 1).max(2) };
    let dar = compute_dar(src_w, src_h, sar_num, sar_den);
    let w_raw = 2.0 * ((h as f64 * dar) / 2.0).round();
    let w = (w_raw.max(2.0) as u32) & !1;
    (w, h)
}

#[derive(Debug, Clone)]
pub struct LadderRung {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub avg_kbps: u32,
    pub maxrate_kbps: u32,
    pub bufsize_kbps: u32,
    #[allow(dead_code)]
    pub codec_family: &'static str,
}

/// Standard H.264 & HEVC bitrate ladder capped cleanly without upscaling (`CapLadder`).
/// Supports both 16:9 and widescreen Cinemascope (2.35:1 / 2.39:1) sources like 1920×800:
/// rung height ceiling is derived from 16:9-equivalent vertical resolution so a 1920×800
/// 1080p Cinemascope source retains its native `1080p` rung (`1920x800`, no upscaling).
pub fn cap_ladder(
    src_w: u32,
    src_h: u32,
    sar_num: u32,
    sar_den: u32,
    max_height_cap: Option<u32>,
    hevc: bool,
    anime_boost: bool,
    mode: &str,
) -> Vec<LadderRung> {
    let dar = compute_dar(src_w, src_h, sar_num, sar_den);
    let display_w = if src_w > 0 {
        let sn = if sar_num == 0 { 1 } else { sar_num };
        let sd = if sar_den == 0 { 1 } else { sar_den };
        ((src_w as f64 * sn as f64) / sd as f64).round() as u32
    } else {
        0
    };
    let effective_h = if src_w > 0 && src_h > 0 {
        let widescreen_equiv_h = if dar >= 1.5 {
            ((display_w as f64) * 9.0 / 16.0).round() as u32
        } else {
            src_h
        };
        src_h.max(widescreen_equiv_h)
    } else {
        src_h
    };
    let ceiling = match max_height_cap {
        Some(c) if c > 0 => effective_h.min(c),
        _ => effective_h,
    };

    // Per-rung target bitrates (name, height, avg_kbps, maxrate_kbps, bufsize_kbps).
    // Calibrated for BluRay-grade 1080p fidelity while staying well under S3 single-part limits:
    // at 16 Mbps maxrate and 8s HLS segments, each segment is <= 16 MiB (< 32 MiB chunk limit).
    let cinemascope_boost = dar >= 1.85;
    let mut steps: Vec<(&str, u32, u32, u32, u32)> = if hevc {
        vec![
            ("240p", 240, 450, 600, 960),
            ("480p", 480, if cinemascope_boost { 1800 } else { 1500 }, if cinemascope_boost { 2400 } else { 2000 }, 3600),
            ("720p", 720, if cinemascope_boost { 4200 } else { 3500 }, if cinemascope_boost { 5600 } else { 4800 }, 8400),
            ("1080p", 1080, 8000, 11000, 16000),
            ("1440p", 1440, 12000, 16000, 22000),
            ("2160p", 2160, 20000, 26000, 36000),
        ]
    } else {
        let boost = |kbps: u32| -> u32 {
            if anime_boost {
                (kbps as f64 * 1.25).round() as u32
            } else {
                kbps
            }
        };
        vec![
            ("240p", 240, boost(600), boost(800), boost(1200)),
            ("480p", 480, boost(if cinemascope_boost { 2400 } else { 2000 }), boost(if cinemascope_boost { 3200 } else { 2600 }), boost(4800)),
            ("720p", 720, boost(if cinemascope_boost { 5400 } else { 4500 }), boost(if cinemascope_boost { 7200 } else { 6000 }), boost(10800)),
            ("1080p", 1080, boost(9500), boost(12800), boost(18000)),
            ("1440p", 1440, boost(15000), boost(19000), boost(26000)),
            ("2160p", 2160, boost(24000), boost(30000), boost(40000)),
        ]
    };

    match mode {
        "single_1080p" => {
            let target_h = ceiling.min(1080);
            steps.retain(|s| s.1 <= target_h + 16);
            if let Some(top) = steps.last().copied() {
                steps = vec![top];
            }
        }
        "fast_preview" => {
            steps.retain(|s| matches!(s.1, 480 | 720 | 1080) && (ceiling == 0 || s.1 <= ceiling + 16));
            if steps.is_empty() {
                steps = vec![("480p", 480, 1200, 1500, 2400)];
            }
        }
        _ => {
            steps.retain(|s| ceiling == 0 || s.1 <= ceiling + 16);
        }
    }

    // Always keep at least one rung (never upscale above source height if source < 240p).
    if steps.is_empty() {
        let fallback_h = if src_h > 0 && src_h < 240 {
            src_h.clamp(144, 240) & !1
        } else {
            ceiling.clamp(144, 240) & !1
        };
        steps.push((
            if fallback_h <= 240 { "240p" } else { "480p" },
            fallback_h,
            if hevc { 240 } else { 400 },
            if hevc { 300 } else { 500 },
            if hevc { 480 } else { 800 },
        ));
    }

    steps
        .into_iter()
        .map(|(name, h, avg, maxr, buf)| {
            let (mut w, mut h_even) = compute_rung_dimensions(src_w, src_h, sar_num, sar_den, h);
            // Never upscale beyond source display width or native height (critical for 2.35:1 / 2.39:1 films).
            if display_w > 0 && w > display_w {
                w = display_w & !1;
                h_even = ((((w as f64) / dar) / 2.0).round().max(1.0) as u32) * 2;
            }
            if src_h > 0 && h_even > src_h {
                h_even = src_h & !1;
                if display_w > 0 {
                    w = ((((h_even as f64) * dar) / 2.0).round().max(1.0) as u32) * 2;
                    if w > display_w {
                        w = display_w & !1;
                    }
                }
            }
            LadderRung {
                name: name.to_string(),
                width: w,
                height: h_even,
                avg_kbps: avg,
                maxrate_kbps: maxr,
                bufsize_kbps: buf,
                codec_family: if hevc { "hevc" } else { "h264" },
            }
        })
        .collect()
}

/// Estimate video stream bitrate (kbps) from a `ProbeResult`, falling back to container bitrate minus audio tracks
/// when `ffprobe` omits per-stream `bit_rate` (common for Matroska MKV containers).
pub fn estimate_source_video_kbps(probe: &ProbeResult) -> Option<u32> {
    if let Some(bps) = probe
        .video_streams
        .first()
        .and_then(|v| v.bitrate)
        .filter(|&b| b >= 200_000)
    {
        return Some((bps / 1000) as u32);
    }
    let total_bps = probe.bitrate.filter(|&b| b > 0).or_else(|| {
        if probe.size_bytes > 0 && probe.duration_sec > 1.0 {
            Some(((probe.size_bytes as f64 * 8.0) / probe.duration_sec) as u64)
        } else {
            None
        }
    })?;
    let known_audio_bps: u64 = probe
        .audio_streams
        .iter()
        .filter_map(|a| a.bitrate)
        .sum();
    let est_audio_bps = if known_audio_bps > 0 {
        known_audio_bps
    } else {
        probe.audio_streams.len() as u64 * 384_000
    };
    let video_bps = total_bps.saturating_sub(est_audio_bps);
    if video_bps >= 200_000 {
        Some((video_bps / 1000) as u32)
    } else {
        None
    }
}

/// Adapt top-rung bitrate to the source video bitrate (in kbps) so low-bitrate web rips are not bloated
/// while high-bitrate BluRay rips (e.g. 10+ Mbps) get generous bitrate for transparent fidelity.
pub fn adapt_rung_bitrates_to_source(
    rungs: &mut [LadderRung],
    src_video_kbps: Option<u32>,
    hevc: bool,
) {
    let Some(src_kbps) = src_video_kbps.filter(|&k| k >= 400) else {
        return;
    };
    for rung in rungs.iter_mut() {
        let is_full_hd_or_above =
            matches!(rung.name.as_str(), "1080p" | "1440p" | "2160p") || rung.height >= 1080;
        if !is_full_hd_or_above {
            continue;
        }
        // High-bitrate 1080p BluRay (>= 9 Mbps source): give HEVC 1080p extra headroom up to 9500k avg.
        let is_1080_rung = rung.name == "1080p" || rung.height <= 1080;
        if is_1080_rung && hevc && src_kbps >= 9000 {
            let blu_avg = ((src_kbps as f64 * 0.85).round() as u32).clamp(8000, 9500);
            if blu_avg > rung.avg_kbps {
                rung.avg_kbps = blu_avg;
                rung.maxrate_kbps = (blu_avg * 135 / 100).max(blu_avg + 2000);
                rung.bufsize_kbps = (rung.maxrate_kbps * 150 / 100).max(rung.bufsize_kbps);
            }
            continue;
        }
        // Lightweight source: avoid inflating far beyond the source bitrate, keeping a clean floor.
        let floor_avg = if hevc {
            if is_1080_rung { 4000 } else { 6000 }
        } else if is_1080_rung {
            5000
        } else {
            8000
        };
        let ceiling_avg = ((src_kbps as f64 * 1.25).round() as u32).max(floor_avg);
        if ceiling_avg < rung.avg_kbps {
            rung.avg_kbps = ceiling_avg;
            rung.maxrate_kbps = (ceiling_avg * 135 / 100).max(ceiling_avg + 1200);
            rung.bufsize_kbps = (rung.maxrate_kbps * 150 / 100).max(rung.bufsize_kbps);
        }
    }
}

/// Pure parser for `ffprobe -print_format json -show_format -show_streams -show_chapters`.
pub fn parse_ffprobe_json(json_str: &str, path: &str, size_bytes: u64) -> Result<ProbeResult, String> {
    let root: serde_json::Value =
        serde_json::from_str(json_str).map_err(|e| format!("Ошибка парсинга JSON ffprobe: {e}"))?;

    let format = root.get("format");
    let container_name = format
        .and_then(|f| f.get("format_name"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let bitrate = format
        .and_then(|f| f.get("bit_rate"))
        .and_then(parse_u64_value);

    let mut duration_sec = format
        .and_then(|f| f.get("duration"))
        .and_then(parse_f64_value)
        .unwrap_or(0.0);

    let mut video_streams = Vec::new();
    let mut audio_streams = Vec::new();
    let mut subtitle_streams = Vec::new();
    let mut attachments = Vec::new();
    let mut max_stream_duration = 0.0f64;
    let mut audio_ordinal = 0usize;
    let mut subtitle_ordinal = 0usize;

    if let Some(streams) = root.get("streams").and_then(|v| v.as_array()) {
        for s in streams {
            let index = s.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let codec_type = s.get("codec_type").and_then(|v| v.as_str()).unwrap_or("");
            if let Some(sd) = s.get("duration").and_then(parse_f64_value) {
                if sd > max_stream_duration {
                    max_stream_duration = sd;
                }
            }

            match codec_type {
                "video" => {
                    // Skip attached cover art pictures (e.g., MP3/M4A embedded JPEG/PNG).
                    let disp = s.get("disposition");
                    let is_attached_pic = disp
                        .and_then(|d| d.get("attached_pic"))
                        .and_then(|v| v.as_i64())
                        .unwrap_or(0)
                        == 1;
                    if is_attached_pic {
                        continue;
                    }
                    let width = s.get("width").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                    let height = s.get("height").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                    let r_frame_rate = s
                        .get("r_frame_rate")
                        .and_then(|v| v.as_str())
                        .unwrap_or("24/1")
                        .to_string();
                    let avg_frame_rate = s
                        .get("avg_frame_rate")
                        .and_then(|v| v.as_str())
                        .unwrap_or(&r_frame_rate)
                        .to_string();
                    let r_fps = parse_frame_rate(&r_frame_rate).unwrap_or(24.0);
                    let avg_fps = parse_frame_rate(&avg_frame_rate).unwrap_or(r_fps);
                    let fps = if avg_fps > 1.0 { avg_fps } else { r_fps };
                    let rate_diff = (avg_fps - r_fps).abs() / r_fps.max(1.0);
                    let is_vfr = rate_diff > 0.015;
                    let suggested_cfr = suggest_cfr_rational(r_fps, is_vfr);

                    let sar_raw = s.get("sample_aspect_ratio").and_then(|v| v.as_str());
                    let (sar_num, sar_den) = parse_sar(sar_raw);
                    let sar_str = format!("{sar_num}:{sar_den}");
                    let dar = compute_dar(width, height, sar_num, sar_den);

                    let pix_fmt = s
                        .get("pix_fmt")
                        .and_then(|v| v.as_str())
                        .unwrap_or("yuv420p")
                        .to_string();
                    let lower_pix = pix_fmt.to_ascii_lowercase();
                    let is_10bit = lower_pix.contains("10")
                        || lower_pix.contains("12")
                        || lower_pix.contains("16")
                        || s.get("bits_per_raw_sample")
                            .and_then(parse_u64_value)
                            .map(|b| b > 8)
                            .unwrap_or(false);

                    let color_space = s.get("color_space").and_then(|v| v.as_str()).map(str::to_string);
                    let color_transfer = s
                        .get("color_transfer")
                        .and_then(|v| v.as_str())
                        .map(str::to_string);
                    let color_primaries = s
                        .get("color_primaries")
                        .and_then(|v| v.as_str())
                        .map(str::to_string);
                    let color_range = s.get("color_range").and_then(|v| v.as_str()).map(str::to_string);

                    let hdr_kind = classify_hdr(color_transfer.as_deref(), color_primaries.as_deref(), s.get("side_data_list"));

                    video_streams.push(ProbeVideoStream {
                        index,
                        codec_name: s
                            .get("codec_name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        profile: s.get("profile").and_then(|v| v.as_str()).map(str::to_string),
                        level: s.get("level").and_then(|v| v.as_i64()).map(|v| v as i32),
                        width,
                        height,
                        r_frame_rate,
                        avg_frame_rate,
                        fps,
                        is_vfr,
                        suggested_cfr,
                        sample_aspect_ratio: sar_str,
                        sar_num,
                        sar_den,
                        dar,
                        pix_fmt,
                        is_10bit,
                        color_space,
                        color_transfer,
                        color_primaries,
                        color_range,
                        hdr_kind,
                        bitrate: s.get("bit_rate").and_then(parse_u64_value),
                    });
                }
                "audio" => {
                    let type_index = audio_ordinal;
                    audio_ordinal += 1;
                    let tags = s.get("tags");
                    let language = tag_get(tags, "language").unwrap_or_else(|| "und".to_string());
                    let title = tag_get(tags, "title").unwrap_or_default();
                    let disp = s.get("disposition");
                    let is_default = disp
                        .and_then(|d| d.get("default"))
                        .and_then(|v| v.as_i64())
                        .unwrap_or(0)
                        == 1;
                    audio_streams.push(ProbeAudioStream {
                        index,
                        type_index,
                        codec_name: s
                            .get("codec_name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        channels: s.get("channels").and_then(|v| v.as_u64()).unwrap_or(2) as u32,
                        channel_layout: s
                            .get("channel_layout")
                            .and_then(|v| v.as_str())
                            .map(str::to_string),
                        sample_rate: s
                            .get("sample_rate")
                            .and_then(parse_u64_value)
                            .unwrap_or(48000) as u32,
                        language,
                        title,
                        bitrate: s.get("bit_rate").and_then(parse_u64_value),
                        is_default,
                    });
                }
                "subtitle" => {
                    let type_index = subtitle_ordinal;
                    subtitle_ordinal += 1;
                    let tags = s.get("tags");
                    let codec_name = s
                        .get("codec_name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let language = tag_get(tags, "language").unwrap_or_else(|| "und".to_string());
                    let title = tag_get(tags, "title").unwrap_or_default();
                    let disp = s.get("disposition");
                    let is_default = disp
                        .and_then(|d| d.get("default"))
                        .and_then(|v| v.as_i64())
                        .unwrap_or(0)
                        == 1;
                    let is_forced = disp
                        .and_then(|d| d.get("forced"))
                        .and_then(|v| v.as_i64())
                        .unwrap_or(0)
                        == 1;
                    let is_bitmap = matches!(
                        codec_name.as_str(),
                        "hdmv_pgs_subtitle" | "dvd_subtitle" | "dvb_subtitle" | "xsub"
                    );
                    subtitle_streams.push(ProbeSubtitleStream {
                        index,
                        type_index,
                        codec_name,
                        language,
                        title,
                        is_default,
                        is_forced,
                        is_bitmap,
                    });
                }
                "attachment" => {
                    let tags = s.get("tags");
                    let filename = tag_get(tags, "filename").unwrap_or_default();
                    let mimetype = tag_get(tags, "mimetype").unwrap_or_default();
                    attachments.push(ProbeAttachmentStream {
                        index,
                        filename,
                        mimetype,
                        size_bytes: s.get("size").and_then(parse_u64_value),
                    });
                }
                _ => {}
            }
        }
    }

    if duration_sec <= 0.0 && max_stream_duration > 0.0 {
        duration_sec = max_stream_duration;
    }

    let mut chapters = Vec::new();
    if let Some(ch_list) = root.get("chapters").and_then(|v| v.as_array()) {
        for ch in ch_list {
            let start_sec = ch.get("start_time").and_then(parse_f64_value).unwrap_or(0.0);
            let end_sec = ch.get("end_time").and_then(parse_f64_value).unwrap_or(start_sec);
            let title = tag_get(ch.get("tags"), "title").unwrap_or_default();
            chapters.push(ProbeChapter {
                start_sec,
                end_sec,
                title,
            });
        }
    }

    Ok(ProbeResult {
        path: path.to_string(),
        duration_sec,
        size_bytes,
        container_name,
        bitrate,
        video_streams,
        audio_streams,
        subtitle_streams,
        attachments,
        chapters,
    })
}

fn classify_hdr(
    color_transfer: Option<&str>,
    color_primaries: Option<&str>,
    side_data_list: Option<&serde_json::Value>,
) -> HdrKind {
    if let Some(trc) = color_transfer {
        let t = trc.to_ascii_lowercase();
        if t == "smpte2084" {
            return HdrKind::Hdr10;
        }
        if t == "arib-std-b67" {
            return HdrKind::Hlg;
        }
    }

    let has_bt2020 = color_primaries
        .map(|p| p.eq_ignore_ascii_case("bt2020"))
        .unwrap_or(false);
    if has_bt2020 {
        if let Some(arr) = side_data_list.and_then(|v| v.as_array()) {
            for item in arr {
                let dt = item
                    .get("side_data_type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if dt.contains("mastering display") || dt.contains("content light level") {
                    return HdrKind::Hdr10;
                }
            }
        }
    }

    HdrKind::Sdr
}

fn tag_get(tags: Option<&serde_json::Value>, key: &str) -> Option<String> {
    let obj = tags?.as_object()?;
    for (k, v) in obj {
        if k.eq_ignore_ascii_case(key) {
            if let Some(s) = v.as_str() {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
    }
    None
}

fn parse_f64_value(v: &serde_json::Value) -> Option<f64> {
    if let Some(n) = v.as_f64() {
        if n.is_finite() {
            return Some(n);
        }
    }
    if let Some(s) = v.as_str() {
        if let Ok(n) = s.trim().parse::<f64>() {
            if n.is_finite() {
                return Some(n);
            }
        }
    }
    None
}

fn parse_u64_value(v: &serde_json::Value) -> Option<u64> {
    if let Some(n) = v.as_u64() {
        return Some(n);
    }
    if let Some(n) = v.as_i64() {
        if n >= 0 {
            return Some(n as u64);
        }
    }
    if let Some(s) = v.as_str() {
        if let Ok(n) = s.trim().parse::<u64>() {
            return Some(n);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hdr10_anime_and_anamorphic_sar_fixtures() {
        let hdr_json = r#"{
          "format": {"format_name": "matroska,webm", "duration": "1421.482000", "bit_rate": "8200000"},
          "streams": [
            {
              "index": 0,
              "codec_type": "video",
              "codec_name": "hevc",
              "profile": "Main 10",
              "level": 150,
              "width": 3840,
              "height": 2160,
              "r_frame_rate": "24000/1001",
              "avg_frame_rate": "24000/1001",
              "sample_aspect_ratio": "1:1",
              "pix_fmt": "yuv420p10le",
              "color_space": "bt2020nc",
              "color_transfer": "smpte2084",
              "color_primaries": "bt2020",
              "side_data_list": [{"side_data_type": "Mastering display metadata"}]
            },
            {
              "index": 1,
              "codec_type": "audio",
              "codec_name": "aac",
              "channels": 2,
              "sample_rate": "48000",
              "tags": {"language": "rus", "title": "AniLibria"},
              "disposition": {"default": 1}
            },
            {
              "index": 2,
              "codec_type": "subtitle",
              "codec_name": "ass",
              "tags": {"language": "rus", "title": "Full"},
              "disposition": {"default": 0, "forced": 0}
            },
            {
              "index": 3,
              "codec_type": "attachment",
              "tags": {"filename": "NotoSans.ttf", "mimetype": "font/ttf"}
            }
          ]
        }"#;

        let parsed = parse_ffprobe_json(hdr_json, "movie.mkv", 1024 * 1024 * 500).unwrap();
        assert!((parsed.duration_sec - 1421.482).abs() < 1e-3);
        assert_eq!(parsed.video_streams.len(), 1);
        let v0 = &parsed.video_streams[0];
        assert_eq!(v0.hdr_kind, HdrKind::Hdr10);
        assert!(v0.is_10bit);
        assert!(!v0.is_vfr);
        assert_eq!(v0.suggested_cfr, "24000/1001");
        assert_eq!(parsed.audio_streams.len(), 1);
        assert!(parsed.audio_streams[0].is_default);
        assert_eq!(parsed.subtitle_streams.len(), 1);
        assert!(!parsed.subtitle_streams[0].is_bitmap);
        assert_eq!(parsed.attachments.len(), 1);
        assert_eq!(parsed.attachments[0].filename, "NotoSans.ttf");

        // Anamorphic BD anime 1440x1080 SAR 4:3 -> 1080p must be 1920x1080
        assert_eq!(compute_rung_dimensions(1440, 1080, 4, 3, 1080), (1920, 1080));
        assert_eq!(compute_rung_dimensions(1920, 1080, 1, 1, 720), (1280, 720));
        assert_eq!(compute_rung_dimensions(1920, 1080, 1, 1, 480), (854, 480));
        assert_eq!(compute_rung_dimensions(1920, 1080, 1, 1, 240), (426, 240));
    }

    #[test]
    fn detects_hlg_vfr_and_rfc6381_codecs() {
        let hlg_json = r#"{
          "format": {"format_name": "mov,mp4", "duration": "600.0"},
          "streams": [{
            "index": 0, "codec_type": "video", "codec_name": "hevc", "profile": "Main 10",
            "level": 120, "width": 1920, "height": 1080,
            "r_frame_rate": "30/1", "avg_frame_rate": "29.2/1",
            "pix_fmt": "yuv420p10le", "color_transfer": "arib-std-b67", "color_primaries": "bt2020"
          }]
        }"#;
        let parsed = parse_ffprobe_json(hlg_json, "hlg.mp4", 100).unwrap();
        assert_eq!(parsed.video_streams[0].hdr_kind, HdrKind::Hlg);
        assert!(parsed.video_streams[0].is_vfr);

        assert_eq!(build_rfc6381_video_codec("h264", "High", 41), "avc1.640029");
        assert_eq!(build_rfc6381_video_codec("h264", "High", 40), "avc1.640028");
        assert_eq!(build_rfc6381_video_codec("h264", "High", 30), "avc1.64001e");
        assert_eq!(
            build_rfc6381_video_codec("hevc", "Main", 123),
            "hvc1.0.1.00000006.L123.b0"
        );
        assert_eq!(
            build_rfc6381_video_codec("hevc", "Main 10", 153),
            "hvc1.0.2.00000004.L153.b0"
        );

        let pkt_vfr = r#"{"packets":[
            {"pts_time":"0.000","duration_time":"0.041667"},
            {"pts_time":"0.041667","duration_time":"0.041667"},
            {"pts_time":"0.083333","duration_time":"0.166667"},
            {"pts_time":"0.250000","duration_time":"0.041667"},
            {"pts_time":"0.291667","duration_time":"0.041667"}
        ]}"#;
        let (is_vfr, med_fps) = detect_vfr_from_packets_json(pkt_vfr);
        assert!(is_vfr);
        assert!(med_fps.unwrap() > 20.0 && med_fps.unwrap() < 26.0);
    }

    #[test]
    fn caps_ladder_without_upscaling() {
        let rungs = cap_ladder(1280, 720, 1, 1, None, false, false, "sdr");
        let heights: Vec<u32> = rungs.iter().map(|r| r.height).collect();
        assert_eq!(heights, vec![240, 480, 720]);

        let single = cap_ladder(1920, 1080, 1, 1, None, false, false, "single_1080p");
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].height, 1080);
        assert_eq!(single[0].width, 1920);

        // 2.35:1 Cinemascope 1080p (1920x800) MUST retain native 1080p rung (1920x800) without upscaling.
        let scope = cap_ladder(1920, 800, 1, 1, None, false, false, "sdr");
        let scope_names: Vec<&str> = scope.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(scope_names, vec!["240p", "480p", "720p", "1080p"]);
        let top = scope.last().unwrap();
        assert_eq!((top.width, top.height), (1920, 800));
        // And no lower rung exceeds source dimensions.
        assert!(scope.iter().all(|r| r.width <= 1920 && r.height <= 800));
    }

    #[test]
    fn distinguishes_absolute_stream_index_from_relative_type_index() {
        let json = r#"{
          "format": {"format_name": "matroska,webm", "duration": "5400.0"},
          "streams": [
            {"index": 0, "codec_type": "video", "codec_name": "h264", "width": 1920, "height": 800, "r_frame_rate": "24000/1001", "avg_frame_rate": "24000/1001", "sample_aspect_ratio": "1:1", "pix_fmt": "yuv420p"},
            {"index": 1, "codec_type": "audio", "codec_name": "ac3", "tags": {"language": "rus"}},
            {"index": 2, "codec_type": "audio", "codec_name": "ac3", "tags": {"language": "eng"}},
            {"index": 3, "codec_type": "subtitle", "codec_name": "subrip", "tags": {"language": "rus"}},
            {"index": 4, "codec_type": "subtitle", "codec_name": "ass", "tags": {"language": "eng"}}
          ]
        }"#;
        let parsed = parse_ffprobe_json(json, "zoolander.mkv", 1024).unwrap();
        assert_eq!(parsed.audio_streams.len(), 2);
        assert_eq!((parsed.audio_streams[0].index, parsed.audio_streams[0].type_index), (1, 0));
        assert_eq!((parsed.audio_streams[1].index, parsed.audio_streams[1].type_index), (2, 1));
        assert_eq!(parsed.subtitle_streams.len(), 2);
        assert_eq!((parsed.subtitle_streams[0].index, parsed.subtitle_streams[0].type_index), (3, 0));
        assert_eq!((parsed.subtitle_streams[1].index, parsed.subtitle_streams[1].type_index), (4, 1));
    }

    #[test]
    fn init_probe_rejects_bogus_24000_fps() {
        let bogus = r#"{"streams":[{"codec_type":"video","codec_name":"h264","width":1920,"height":800,"r_frame_rate":"24000/1","avg_frame_rate":"0/0"}]}"#;
        let info = parse_init_probe_json(bogus).unwrap();
        assert!(info.fps < 240.0);
        assert!((info.fps - 24.0).abs() < 1e-6);
    }

    #[test]
    fn bluray_1080p_ladder_gets_high_bitrate_and_adapts_to_light_sources() {
        let mut bluray = cap_ladder(1920, 816, 1, 1, None, true, false, "hevc");
        adapt_rung_bitrates_to_source(&mut bluray, Some(11_200), true);
        let top = bluray.iter().find(|r| r.name == "1080p").unwrap();
        assert!(top.avg_kbps >= 8500, "expected generous BluRay 1080p HEVC avg_kbps, got {}", top.avg_kbps);
        assert!(top.maxrate_kbps >= 12000);
        assert!(top.bufsize_kbps >= 16000);

        let mut light_rip = cap_ladder(1920, 1080, 1, 1, None, true, false, "hevc");
        adapt_rung_bitrates_to_source(&mut light_rip, Some(2_500), true);
        let light_top = light_rip.iter().find(|r| r.name == "1080p").unwrap();
        assert!(light_top.avg_kbps >= 4000 && light_top.avg_kbps < 8000);
    }
}
