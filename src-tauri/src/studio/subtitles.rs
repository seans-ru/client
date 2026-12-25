use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

use super::ffmpeg_fetch::configure_no_window;

/// Validate & sanitize a track/subtitle slug to strictly match `^[a-z0-9][a-z0-9_-]{1,47}$`
/// and ensure uniqueness within `used`.
pub fn allocate_slug(base: &str, used: &mut HashSet<String>) -> String {
    let mut clean = sanitize_slug(base);
    if clean.len() < 2 {
        clean = format!("t_{clean}");
        clean.truncate(48);
    }
    if used.insert(clean.clone()) {
        return clean;
    }
    for idx in 2..999 {
        let suffix = format!("_{idx}");
        let max_base = 48usize.saturating_sub(suffix.len());
        let candidate = format!("{}{suffix}", &clean[..clean.len().min(max_base)]);
        if used.insert(candidate.clone()) {
            return candidate;
        }
    }
    let fallback = format!("track_{}", used.len() + 1);
    used.insert(fallback.clone());
    fallback
}

pub fn sanitize_slug(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_sep = false;
    for ch in raw.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            out.push(lower);
            prev_sep = false;
        } else if (lower == '_' || lower == '-' || lower.is_whitespace()) && !out.is_empty() && !prev_sep {
            out.push('_');
            prev_sep = true;
        }
    }
    let trimmed = out.trim_matches('_').trim_matches('-');
    let mut result = String::new();
    for ch in trimmed.chars().take(48) {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            result.push(ch);
        }
    }
    if result.starts_with('_') || result.starts_with('-') {
        result = format!("t{}", &result[1..]);
    }
    if result.is_empty() {
        result = "und_trk".to_string();
    }
    result
}

/// Build canonical audio track slug (`{lang}_{kind}`) from metadata.
pub fn build_audio_slug(lang: &str, flags: &[String], title: &str) -> String {
    let norm_lang = normalize_lang_code(lang);
    let joined = format!("{} {}", title.to_ascii_lowercase(), flags.join(" ").to_ascii_lowercase());
    let kind = if flags.iter().any(|f| f == "studio_dub") || joined.contains("anilibria") {
        "dub"
    } else if flags.iter().any(|f| f == "dub") || joined.contains("dub") || joined.contains("дубляж") {
        "dub"
    } else if flags.iter().any(|f| f == "one_voice") || joined.contains("одноголос") || joined.contains("onevoice") {
        "onevoice"
    } else if flags.iter().any(|f| f == "voice") || joined.contains("многоголос") || joined.contains("vo") {
        "vo"
    } else if flags.iter().any(|f| f == "commentary") || joined.contains("comment") {
        "comment"
    } else if flags.iter().any(|f| f == "original") || norm_lang == "ja" || joined.contains("orig") || joined.contains("ориг") {
        "orig"
    } else {
        "audio"
    };
    format!("{norm_lang}_{kind}")
}

/// Build canonical subtitle track slug (`{lang}_{kind}`) from metadata.
pub fn build_subtitle_slug(lang: &str, kind: &str, forced: bool, title: &str) -> String {
    let norm_lang = normalize_lang_code(lang);
    let lower_title = title.to_ascii_lowercase();
    let resolved_kind = if forced || kind == "forced" || lower_title.contains("forced") {
        "forced"
    } else if kind == "signs" || lower_title.contains("sign") || lower_title.contains("надпис") {
        "signs"
    } else if kind == "ext" {
        "ext"
    } else {
        "full"
    };
    format!("{norm_lang}_{resolved_kind}")
}

fn normalize_lang_code(raw: &str) -> String {
    let l = raw.trim().to_ascii_lowercase();
    match l.as_str() {
        "ru" | "rus" | "russian" | "русский" => "ru".into(),
        "en" | "eng" | "english" | "английский" => "en".into(),
        "ja" | "jpn" | "jp" | "japanese" | "японский" => "ja".into(),
        "uk" | "ukr" | "ukrainian" => "uk".into(),
        "de" | "deu" | "ger" => "de".into(),
        "fr" | "fra" | "fre" => "fr".into(),
        "es" | "spa" => "es".into(),
        "it" | "ita" => "it".into(),
        "ko" | "kor" => "ko".into(),
        "zh" | "zho" | "chi" => "zh".into(),
        "" | "und" => "und".into(),
        other => sanitize_slug(other).chars().take(4).collect(),
    }
}

/// Extract embedded subtitle stream from source container into `{out_dir}/subtitles.{ext}`.
/// Note: `sub_stream_index` MUST be the 0-based subtitle-only ordinal (`0:s:N`).
pub fn extract_embedded_subtitle(
    ffmpeg_path: &Path,
    src_path: &Path,
    sub_stream_index: usize,
    codec_name: &str,
    out_dir: &Path,
) -> Result<String, String> {
    super::probe::validate_input_file_path(src_path)?;
    fs::create_dir_all(out_dir).map_err(|e| format!("Не удалось создать каталог субтитров: {e}"))?;
    let (ext, copy_codec): (&str, bool) = match codec_name.to_ascii_lowercase().as_str() {
        "ass" => ("ass", true),
        "ssa" => ("ssa", true),
        "subrip" | "srt" => ("srt", true),
        "webvtt" => ("vtt", true),
        "mov_text" => ("srt", false),
        _ => ("srt", false),
    };

    let out_file = out_dir.join(format!("subtitles.{ext}"));
    let mut cmd = Command::new(ffmpeg_path);
    cmd.args([
        "-y",
        "-hide_banner",
        "-nostdin",
        "-i",
    ])
    .arg(src_path)
    .args([
        "-map",
        &format!("0:s:{sub_stream_index}"),
        "-vn",
        "-an",
        "-dn",
        "-c:s",
        if copy_codec { "copy" } else { "srt" },
    ])
    .arg(&out_file)
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::piped());
    configure_no_window(&mut cmd);

    let output = cmd
        .output()
        .map_err(|e| format!("Ошибка извлечения субтитров: {e}"))?;
    if !output.status.success() {
        let stderr_text = String::from_utf8_lossy(&output.stderr);
        let stderr_tail: Vec<&str> = stderr_text
            .lines()
            .filter(|l| !l.trim().is_empty())
            .rev()
            .take(3)
            .collect();
        let detail = stderr_tail.into_iter().rev().collect::<Vec<_>>().join(" | ");
        return Err(format!(
            "Не удалось извлечь субтитры 0:s:{sub_stream_index}: {detail}"
        ));
    }
    Ok(format!("subtitles.{ext}"))
}

/// Copy an external subtitle file into `out_dir/subtitles.{ext}` while normalizing
/// UTF-16 LE/BE, UTF-8 BOM, and Windows-1251 `.srt` into clean UTF-8.
pub fn copy_and_normalize_external_subtitle(
    src_path: &Path,
    out_dir: &Path,
) -> Result<String, String> {
    super::probe::validate_input_file_path(src_path)?;
    fs::create_dir_all(out_dir).map_err(|e| format!("Не удалось создать каталог субтитров: {e}"))?;
    let raw_ext = src_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("srt")
        .to_ascii_lowercase();
    let ext = match raw_ext.as_str() {
        "ass" | "ssa" | "srt" | "vtt" => raw_ext.as_str(),
        _ => "srt",
    };
    let bytes =
        fs::read(src_path).map_err(|e| format!("Не удалось прочитать субтитры: {e}"))?;
    let utf8 = decode_subtitle_bytes(&bytes, ext)?;
    let out_name = format!("subtitles.{ext}");
    fs::write(out_dir.join(&out_name), utf8.as_bytes())
        .map_err(|e| format!("Не удалось сохранить субтитры: {e}"))?;
    Ok(out_name)
}

/// Decode raw subtitle bytes (UTF-8 with/without BOM, UTF-16 LE/BE, or Windows-1251 for `.srt`) to UTF-8.
pub fn decode_subtitle_bytes(bytes: &[u8], ext: &str) -> Result<String, String> {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        let body = std::str::from_utf8(&bytes[3..])
            .map_err(|e| format!("Невалидный UTF-8 в субтитрах: {e}"))?;
        return Ok(body.to_string());
    }

    // UTF-16 LE BOM
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let text = decode_utf16_bytes(&bytes[2..], true)?;
        return Ok(text);
    }

    // UTF-16 BE BOM
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let text = decode_utf16_bytes(&bytes[2..], false)?;
        return Ok(text);
    }

    if let Ok(valid) = std::str::from_utf8(bytes) {
        return Ok(valid.to_string());
    }

    // Windows-1251 fallback for `.srt` files from Russian releases
    if ext.eq_ignore_ascii_case("srt") || ext.eq_ignore_ascii_case("sub") {
        return Ok(decode_windows_1251(bytes));
    }

    Err(format!(
        "Файл субтитров .{ext} не в кодировке UTF-8 или UTF-16"
    ))
}

fn decode_utf16_bytes(bytes: &[u8], little_endian: bool) -> Result<String, String> {
    let mut units = Vec::with_capacity(bytes.len() / 2);
    let mut chunks = bytes.chunks_exact(2);
    for c in chunks.by_ref() {
        let u = if little_endian {
            u16::from_le_bytes([c[0], c[1]])
        } else {
            u16::from_be_bytes([c[0], c[1]])
        };
        units.push(u);
    }
    String::from_utf16(&units).map_err(|e| format!("Ошибка декодирования UTF-16: {e}"))
}

/// Pure Rust Windows-1251 decoder (zero extra crate dependencies).
pub fn decode_windows_1251(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        let ch = match b {
            0x00..=0x7F => b as char,
            0xC0..=0xDF => char::from_u32(0x0410 + (b - 0xC0) as u32).unwrap_or('?'), // А-Я
            0xE0..=0xFF => char::from_u32(0x0430 + (b - 0xE0) as u32).unwrap_or('?'), // а-я
            0xA8 => 'Ё',
            0xB8 => 'ё',
            0xAA => 'Є',
            0xBA => 'є',
            0xB2 => 'І',
            0xB3 => 'і',
            0xAF => 'Ї',
            0xBF => 'ї',
            0xA1 => 'Ў',
            0xA2 => 'ў',
            0xB9 => '№',
            0x96 => '–',
            0x97 => '—',
            0xAB => '«',
            0xBB => '»',
            _ => '?',
        };
        out.push(ch);
    }
    out
}

/// Extract embedded MKV font attachments (`.ttf`, `.otf`, `.ttc`) into `fonts_dir`.
pub fn extract_mkv_fonts(
    ffmpeg_path: &Path,
    src_path: &Path,
    attachments: &[(usize, String)],
    fonts_dir: &Path,
) -> Result<Vec<(String, u64)>, String> {
    if attachments.is_empty() {
        return Ok(Vec::new());
    }
    fs::create_dir_all(fonts_dir)
        .map_err(|e| format!("Не удалось создать каталог шрифтов: {e}"))?;

    let mut extracted = Vec::new();
    for (idx, raw_name) in attachments {
        let safe_name = sanitize_font_filename(raw_name, *idx);
        let target = fonts_dir.join(&safe_name);
        let mut cmd = Command::new(ffmpeg_path);
        cmd.args(["-y", "-hide_banner", "-nostdin"])
            .arg(format!("-dump_attachment:{idx}"))
            .arg(&target)
            .arg("-i")
            .arg(src_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        configure_no_window(&mut cmd);

        let _ = cmd.status();
        if target.is_file() {
            let size = fs::metadata(&target).map(|m| m.len()).unwrap_or(0);
            if size > 0 {
                extracted.push((safe_name, size));
            } else {
                let _ = fs::remove_file(&target);
            }
        }
    }
    Ok(extracted)
}

pub fn sanitize_font_filename(raw: &str, idx: usize) -> String {
    let orig_ext = Path::new(raw)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let clean_ext = if matches!(orig_ext.as_str(), "ttf" | "otf" | "ttc" | "woff" | "woff2") {
        orig_ext.as_str()
    } else {
        "ttf"
    };
    let raw_stem = raw
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(raw);
    let stem_part = Path::new(raw_stem)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(raw_stem);
    let base = stem_part
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else if c.is_whitespace() || c == '.' {
                '_'
            } else {
                '_'
            }
        })
        .collect::<String>();
    let trimmed = base.trim_matches('_').trim_matches('-');
    if trimmed.is_empty() || super::probe::is_windows_reserved_name(trimmed) {
        return format!("font_{idx:03}.{clean_ext}");
    }
    format!("{trimmed}.{clean_ext}")
}

/// Generate full single-file WebVTT from an ASS/SRT/VTT subtitle using FFmpeg.
pub fn convert_to_webvtt(
    ffmpeg_path: &Path,
    input_sub: &Path,
    out_vtt: &Path,
) -> Result<(), String> {
    let mut cmd = Command::new(ffmpeg_path);
    cmd.args(["-y", "-hide_banner", "-nostdin", "-i"])
        .arg(input_sub)
        .args(["-c:s", "webvtt"])
        .arg(out_vtt)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    configure_no_window(&mut cmd);

    let output = cmd
        .output()
        .map_err(|e| format!("Ошибка генерации WebVTT: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "FFmpeg webvtt вернул ошибку: {}",
            String::from_utf8_lossy(&output.stderr)
                .lines()
                .last()
                .unwrap_or("ошибка")
        ));
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct VttCue {
    pub start_sec: f64,
    pub end_sec: f64,
    pub payload: String,
}

/// Parse cue blocks from a WebVTT file.
pub fn parse_webvtt_cues(content: &str) -> Vec<VttCue> {
    let normalized = content.replace("\r\n", "\n").replace('\r', "\n");
    let mut cues = Vec::new();
    let mut lines = normalized.lines().peekable();

    while let Some(line) = lines.next() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("WEBVTT") || trimmed.starts_with("NOTE") {
            continue;
        }
        // Optional cue identifier line right before timestamp arrow
        let timing_line = if trimmed.contains("-->") {
            trimmed
        } else {
            match lines.peek() {
                Some(next) if next.contains("-->") => {
                    let t = lines.next().unwrap().trim();
                    t
                }
                _ => continue,
            }
        };

        let Some((start_raw, rest)) = timing_line.split_once("-->") else {
            continue;
        };
        let end_raw = rest.split_whitespace().next().unwrap_or("");
        let (Some(start_sec), Some(end_sec)) = (
            parse_vtt_timestamp(start_raw.trim()),
            parse_vtt_timestamp(end_raw.trim()),
        ) else {
            continue;
        };

        let mut payload_lines = Vec::new();
        for body_line in lines.by_ref() {
            if body_line.trim().is_empty() {
                break;
            }
            payload_lines.push(body_line);
        }
        cues.push(VttCue {
            start_sec,
            end_sec: end_sec.max(start_sec + 0.05),
            payload: payload_lines.join("\n"),
        });
    }
    cues
}

pub fn parse_vtt_timestamp(ts: &str) -> Option<f64> {
    let parts: Vec<&str> = ts.split(':').collect();
    match parts.len() {
        3 => {
            let h: f64 = parts[0].parse().ok()?;
            let m: f64 = parts[1].parse().ok()?;
            let s: f64 = parts[2].parse().ok()?;
            Some(h * 3600.0 + m * 60.0 + s)
        }
        2 => {
            let m: f64 = parts[0].parse().ok()?;
            let s: f64 = parts[1].parse().ok()?;
            Some(m * 60.0 + s)
        }
        _ => None,
    }
}

pub fn format_vtt_timestamp(sec: f64) -> String {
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

/// Deterministically generate HLS WebVTT segments (`seg_%05d.vtt`) and `index.m3u8`.
/// Every single segment (including empty ones!) starts with:
/// `WEBVTT\nX-TIMESTAMP-MAP=MPEGTS:0,LOCAL:00:00:00.000\n\n`.
pub fn write_segmented_hls_vtt(
    vtt_content: &str,
    duration_sec: f64,
    segment_duration_sec: f64,
    out_dir: &Path,
) -> Result<(usize, f64), String> {
    fs::create_dir_all(out_dir)
        .map_err(|e| format!("Не удалось создать каталог HLS VTT: {e}"))?;

    let seg_dur = segment_duration_sec.max(1.0);
    let total_dur = duration_sec.max(seg_dur);
    let segment_count = ((total_dur / seg_dur).ceil() as usize).max(1);
    let cues = parse_webvtt_cues(vtt_content);

    let mut max_actual_seg = 1.0f64;
    let mut playlist = String::new();
    playlist.push_str("#EXTM3U\n");
    playlist.push_str("#EXT-X-VERSION:7\n");
    let target_dur = (seg_dur.ceil() as u64).max(1);
    playlist.push_str(&format!("#EXT-X-TARGETDURATION:{target_dur}\n"));
    playlist.push_str("#EXT-X-MEDIA-SEQUENCE:0\n");
    playlist.push_str("#EXT-X-PLAYLIST-TYPE:VOD\n");

    for seg_idx in 0..segment_count {
        let seg_start = seg_idx as f64 * seg_dur;
        let seg_end = ((seg_idx + 1) as f64 * seg_dur).min(total_dur).max(seg_start + 0.05);
        let actual_dur = seg_end - seg_start;
        if actual_dur > max_actual_seg {
            max_actual_seg = actual_dur;
        }

        let mut seg_body =
            String::from("WEBVTT\nX-TIMESTAMP-MAP=MPEGTS:0,LOCAL:00:00:00.000\n\n");
        for cue in &cues {
            if cue.end_sec > seg_start && cue.start_sec < seg_end {
                let cs = cue.start_sec.max(seg_start);
                let ce = cue.end_sec.min(seg_end);
                if ce > cs {
                    seg_body.push_str(&format!(
                        "{} --> {}\n{}\n\n",
                        format_vtt_timestamp(cs),
                        format_vtt_timestamp(ce),
                        cue.payload
                    ));
                }
            }
        }

        let seg_name = format!("seg_{seg_idx:05}.vtt");
        fs::write(out_dir.join(&seg_name), seg_body.as_bytes())
            .map_err(|e| format!("Не удалось записать {seg_name}: {e}"))?;

        playlist.push_str(&format!("#EXTINF:{actual_dur:.6},\n{seg_name}\n"));
    }

    playlist.push_str("#EXT-X-ENDLIST\n");
    fs::write(out_dir.join("index.m3u8"), playlist.as_bytes())
        .map_err(|e| format!("Не удалось записать subs/index.m3u8: {e}"))?;

    Ok((segment_count, max_actual_seg))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_utf8_utf16_and_windows1251_srt() {
        // Windows-1251: "Привет" = CF F0 E8 E2 E5 F2
        let cp1251 = [0xCF, 0xF0, 0xE8, 0xE2, 0xE5, 0xF2];
        assert_eq!(decode_subtitle_bytes(&cp1251, "srt").unwrap(), "Привет");

        // UTF-8 BOM
        let mut utf8_bom = vec![0xEF, 0xBB, 0xBF];
        utf8_bom.extend_from_slice("Субтитры".as_bytes());
        assert_eq!(decode_subtitle_bytes(&utf8_bom, "ass").unwrap(), "Субтитры");

        // UTF-16 LE BOM
        let mut utf16le = vec![0xFF, 0xFE];
        for u in "Аниме".encode_utf16() {
            utf16le.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(decode_subtitle_bytes(&utf16le, "ass").unwrap(), "Аниме");
    }

    #[test]
    fn writes_segmented_hls_vtt_with_timestamp_map_on_empty_and_nonempty_segments() {
        let tmp = std::env::temp_dir().join(format!("seans-vtt-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);

        let vtt = "WEBVTT\n\n00:00:01.000 --> 00:00:03.500\nПривет!\n\n00:00:06.000 --> 00:00:09.000\nПока!\n";
        let (count, max_dur) = write_segmented_hls_vtt(vtt, 10.0, 4.0, &tmp).unwrap();
        assert_eq!(count, 3);
        assert!((max_dur - 4.0).abs() < 1e-6);

        // Segment 0 has cue 1, Segment 1 has cue 2, Segment 2 is empty — ALL must have WEBVTT + X-TIMESTAMP-MAP
        for idx in 0..3 {
            let seg = fs::read_to_string(tmp.join(format!("seg_{idx:05}.vtt"))).unwrap();
            assert!(seg.starts_with("WEBVTT\nX-TIMESTAMP-MAP=MPEGTS:0,LOCAL:00:00:00.000\n\n"));
        }
        assert!(fs::read_to_string(tmp.join("seg_00000.vtt")).unwrap().contains("Привет!"));
        assert!(fs::read_to_string(tmp.join("seg_00001.vtt")).unwrap().contains("Пока!"));

        let idx_m3u8 = fs::read_to_string(tmp.join("index.m3u8")).unwrap();
        assert!(idx_m3u8.contains("#EXT-X-PLAYLIST-TYPE:VOD"));
        assert!(idx_m3u8.contains("seg_00000.vtt"));
        assert!(idx_m3u8.ends_with("#EXT-X-ENDLIST\n"));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn slug_sanitization_matches_backend_regex() {
        let mut used = HashSet::new();
        let s1 = allocate_slug(&build_audio_slug("ru", &["dub".into()], "Дубляж AniLibria"), &mut used);
        let s2 = allocate_slug(&build_audio_slug("ru", &["dub".into()], "Дубляж AniLibria"), &mut used);
        assert_eq!(s1, "ru_dub");
        assert_eq!(s2, "ru_dub_2");
        assert!(s1.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-'));
    }
}
