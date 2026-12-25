use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use super::ffmpeg_fetch::configure_no_window;

pub const TILE_WIDTH: u32 = 320;
pub const TILE_HEIGHT: u32 = 180;
pub const COLS: u32 = 5;
pub const ROWS: u32 = 5;
pub const TILES_PER_SPRITE: u32 = COLS * ROWS;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScrubPreviewMeta {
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

/// Compute deterministic sprite interval `clamp(round(duration_sec / 100), 4, 30)`.
pub fn compute_sprite_interval(duration_sec: f64, override_interval: Option<f64>) -> f64 {
    if let Some(ov) = override_interval {
        if ov.is_finite() && ov >= 1.0 {
            return ov.clamp(1.0, 60.0);
        }
    }
    let dur = if duration_sec.is_finite() && duration_sec > 0.0 {
        duration_sec
    } else {
        24.0
    };
    (dur / 100.0).round().clamp(4.0, 30.0)
}

/// Compute number of thumbnail frames and sprite atlas count for a duration & interval.
pub fn compute_thumb_count(duration_sec: f64, interval_sec: f64) -> (usize, usize) {
    let dur = duration_sec.max(0.0);
    let int = interval_sec.max(1.0);
    let count = if dur <= 2.0 {
        1
    } else {
        (((dur - 2.0) / int).floor() as usize).max(1)
    };
    let sprites = ((count as u32).div_ceil(TILES_PER_SPRITE)) as usize;
    (count, sprites.max(1))
}

/// Format `HH:MM:SS.mmm` for WebVTT timestamps.
pub fn format_vtt_time(sec: f64) -> String {
    let clamped = sec.max(0.0);
    let total_ms = (clamped * 1000.0).round() as u64;
    let ms = total_ms % 1000;
    let total_s = total_ms / 1000;
    let s = total_s % 60;
    let total_m = total_s / 60;
    let m = total_m % 60;
    let h = total_m / 60;
    format!("{h:02}:{m:02}:{s:02}.{ms:03}")
}

/// Deterministically render `preview/thumbnails.vtt` with strictly relative `sprite_XXX.jpg#xywh=x,y,w,h`.
pub fn render_thumbnails_vtt(duration_sec: f64, interval_sec: f64, ext: &str) -> (String, usize, usize) {
    let int = interval_sec.max(1.0);
    let dur = duration_sec.max(1.0);
    let (thumb_count, sprite_count) = compute_thumb_count(dur, int);
    let ext_clean = if ext.trim_start_matches('.').eq_ignore_ascii_case("webp") {
        "webp"
    } else {
        "jpg"
    };

    let mut vtt = String::from("WEBVTT\n\n");
    for idx in 0..thumb_count {
        let start_sec = if dur <= 2.0 {
            0.0
        } else {
            (idx as f64 * int).min(dur)
        };
        let end_sec = if idx + 1 == thumb_count {
            dur.max(start_sec + 0.1)
        } else {
            ((idx + 1) as f64 * int).min(dur).max(start_sec + 0.05)
        };
        let sprite_idx = (idx as u32) / TILES_PER_SPRITE;
        let local_idx = (idx as u32) % TILES_PER_SPRITE;
        let col = local_idx % COLS;
        let row = local_idx / COLS;
        let x = col * TILE_WIDTH;
        let y = row * TILE_HEIGHT;

        vtt.push_str(&format!(
            "{} --> {}\nsprite_{sprite_idx:03}.{ext_clean}#xywh={x},{y},{TILE_WIDTH},{TILE_HEIGHT}\n\n",
            format_vtt_time(start_sec),
            format_vtt_time(end_sec),
        ));
    }
    (vtt, thumb_count, sprite_count)
}

/// Build FFmpeg argv for generating 5×5 320×180 sprite atlases (`sprite_%03d.jpg` or `.webp`).
pub fn build_scrub_sprite_args(
    input_path: &Path,
    out_pattern: &Path,
    duration_sec: f64,
    interval_sec: f64,
    format: &str,
) -> Vec<String> {
    let int = interval_sec.max(1.0);
    let fps_int = if duration_sec > 0.0 && duration_sec < int * 2.0 {
        (duration_sec / 2.0).max(0.25)
    } else {
        int
    };
    let skip = if duration_sec > 2.0 { "2" } else { "0" };
    let codec_args: Vec<String> = if format.eq_ignore_ascii_case("webp") {
        vec![
            "-c:v".into(),
            "libwebp".into(),
            "-quality".into(),
            "72".into(),
            "-compression_level".into(),
            "4".into(),
        ]
    } else {
        vec!["-c:v".into(), "mjpeg".into(), "-q:v".into(), "4".into()]
    };

    let tile_pix_fmt = if format.eq_ignore_ascii_case("webp") {
        ""
    } else {
        "format=yuvj420p,"
    };
    let mut args = vec![
        "-y".into(),
        "-hide_banner".into(),
        "-nostdin".into(),
        "-ss".into(),
        skip.into(),
        "-i".into(),
        input_path.to_string_lossy().into_owned(),
        "-vf".into(),
        format!(
            "fps=1/{fps_int:.3}:round=down,scale={TILE_WIDTH}:{TILE_HEIGHT}:force_original_aspect_ratio=decrease,pad={TILE_WIDTH}:{TILE_HEIGHT}:(ow-iw)/2:(oh-ih)/2:black,{tile_pix_fmt}tile={COLS}x{ROWS}"
        ),
        "-an".into(),
        "-sn".into(),
        "-dn".into(),
        "-fps_mode".into(),
        "vfr".into(),
    ];
    args.extend(codec_args);
    args.push("-start_number".into());
    args.push("0".into());
    args.push(out_pattern.to_string_lossy().into_owned());
    args
}

/// Generate 5×5 sprite atlases, deterministic `preview/thumbnails.vtt`, and optional `preview/poster.jpg`.
pub fn generate_scrub_sprites(
    ffmpeg_path: &Path,
    input_path: &Path,
    out_preview_dir: &Path,
    duration_sec: f64,
    interval_override: Option<f64>,
    format: &str,
    generate_poster: bool,
) -> Result<ScrubPreviewMeta, String> {
    fs::create_dir_all(out_preview_dir)
        .map_err(|e| format!("Не удалось создать каталог preview: {e}"))?;

    let ext = if format.eq_ignore_ascii_case("webp") {
        "webp"
    } else {
        "jpg"
    };
    let interval = compute_sprite_interval(duration_sec, interval_override);
    let (vtt_text, expected_thumbs, _) = render_thumbnails_vtt(duration_sec, interval, ext);
    let vtt_path = out_preview_dir.join("thumbnails.vtt");
    fs::write(&vtt_path, vtt_text.as_bytes())
        .map_err(|e| format!("Не удалось записать thumbnails.vtt: {e}"))?;

    let pattern = out_preview_dir.join(format!("sprite_%03d.{ext}"));
    let args = build_scrub_sprite_args(input_path, &pattern, duration_sec, interval, ext);

    let mut cmd = Command::new(ffmpeg_path);
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    configure_no_window(&mut cmd);

    let output = cmd
        .output()
        .map_err(|e| format!("Ошибка генерации спрайтов превью: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "FFmpeg scrub sprite вернул ошибку: {}",
            String::from_utf8_lossy(&output.stderr)
                .lines()
                .last()
                .unwrap_or("ошибка")
        ));
    }

    let mut sprite_keys = Vec::new();
    for idx in 0..500u32 {
        let name = format!("sprite_{idx:03}.{ext}");
        let p = out_preview_dir.join(&name);
        if p.is_file() && fs::metadata(&p).map(|m| m.len() > 0).unwrap_or(false) {
            sprite_keys.push(format!("preview/{name}"));
        } else {
            break;
        }
    }

    if sprite_keys.is_empty() {
        return Err("Спрайты превью не были созданы".to_string());
    }

    let poster_key = if generate_poster {
        let poster_path = out_preview_dir.join("poster.jpg");
        if extract_poster_frame(ffmpeg_path, input_path, &poster_path, duration_sec).is_ok()
            && poster_path.is_file()
        {
            Some("preview/poster.jpg".to_string())
        } else {
            None
        }
    } else {
        None
    };

    Ok(ScrubPreviewMeta {
        vtt_key: "preview/thumbnails.vtt".to_string(),
        sprite_keys,
        poster_key,
        interval_sec: interval,
        tile_width: TILE_WIDTH,
        tile_height: TILE_HEIGHT,
        columns: COLS,
        rows: ROWS,
        thumb_count: expected_thumbs,
    })
}

fn extract_poster_frame(
    ffmpeg_path: &Path,
    input_path: &Path,
    out_poster: &Path,
    duration_sec: f64,
) -> Result<(), String> {
    let seek = if duration_sec > 1.5 {
        (duration_sec * 0.25).min((duration_sec - 0.5).max(0.0)).clamp(0.5, 60.0)
    } else {
        0.0
    };
    let mut cmd = Command::new(ffmpeg_path);
    cmd.args([
        "-y",
        "-hide_banner",
        "-nostdin",
        "-ss",
        &format!("{seek:.2}"),
        "-i",
    ])
    .arg(input_path)
    .args([
        "-frames:v",
        "1",
        "-vf",
        "scale=1280:720:force_original_aspect_ratio=decrease,pad=1280:720:(ow-iw)/2:(oh-ih)/2:black,format=yuvj420p",
        "-an",
        "-sn",
        "-dn",
        "-c:v",
        "mjpeg",
        "-q:v",
        "3",
    ])
    .arg(out_poster)
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null());
    configure_no_window(&mut cmd);

    let status = cmd.status().map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err("poster frame failed".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_deterministic_thumbnails_vtt_with_relative_xywh() {
        let interval = compute_sprite_interval(2400.0, None);
        assert_eq!(interval, 24.0);

        let (vtt, count, sprites) = render_thumbnails_vtt(2400.0, interval, "jpg");
        assert_eq!(count, 99);
        assert_eq!(sprites, 4);
        assert!(vtt.starts_with("WEBVTT\n\n"));
        assert!(vtt.contains("sprite_000.jpg#xywh=0,0,320,180"));
        assert!(vtt.contains("sprite_000.jpg#xywh=320,0,320,180"));
        assert!(vtt.contains("sprite_000.jpg#xywh=0,180,320,180"));
        // 25th tile wraps onto sprite_001.jpg at (0,0)
        assert!(vtt.contains("sprite_001.jpg#xywh=0,0,320,180"));
        assert!(!vtt.contains(".."));
    }

    #[test]
    fn clamps_interval_to_4_and_30_seconds() {
        assert_eq!(compute_sprite_interval(120.0, None), 4.0);
        assert_eq!(compute_sprite_interval(1440.0, None), 14.0);
        assert_eq!(compute_sprite_interval(10800.0, None), 30.0);
    }
}
