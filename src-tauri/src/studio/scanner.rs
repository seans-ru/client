use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackPathHints {
    pub language: String,
    pub kind: String,
    pub label: String,
    pub flags: Vec<String>,
    pub confidence: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExternalSidecarFile {
    pub path: String,
    pub file_name: String,
    pub size_bytes: u64,
    pub extension: String,
    pub hints: TrackPathHints,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScannedEpisodeDraft {
    pub id: String,
    pub primary_video_path: String,
    pub relative_path: String,
    pub file_name: String,
    pub size_bytes: u64,
    pub src_fingerprint: String,
    pub parsed_title: String,
    pub release_group: String,
    pub quality: String,
    pub season: i32,
    pub episode: i32,
    pub episode_end: Option<i32>,
    pub is_pack: bool,
    pub version: u32,
    pub folder_hints: TrackPathHints,
    pub external_audio: Vec<ExternalSidecarFile>,
    pub external_subtitles: Vec<ExternalSidecarFile>,
    pub external_fonts: Vec<ExternalSidecarFile>,
    /// Alternate `.mkv`/`.mp4` files matching the same `(season, episode)` that can supply extra audio tracks.
    pub alt_video_candidates: Vec<ExternalSidecarFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkippedSampleFile {
    pub path: String,
    pub relative_path: String,
    pub file_name: String,
    pub size_bytes: u64,
    pub reason: String,
    pub season: i32,
    pub episode: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScannedArtworkFile {
    pub path: String,
    pub file_name: String,
    pub kind: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanResult {
    pub root_path: String,
    pub mode: String,
    pub episodes: Vec<ScannedEpisodeDraft>,
    pub skipped_samples: Vec<SkippedSampleFile>,
    pub artwork: Vec<ScannedArtworkFile>,
    pub detected_release_group: String,
}

#[derive(Debug, Clone)]
struct DiscoveredFile {
    abs_path: PathBuf,
    rel_path: String,
    file_name: String,
    stem: String,
    size_bytes: u64,
}

#[derive(Debug, Clone)]
pub struct ParsedEpisodeName {
    pub title: String,
    pub release_group: String,
    pub quality: String,
    pub season: i32,
    pub episode: i32,
    pub episode_end: Option<i32>,
    pub is_pack: bool,
    pub version: u32,
}

const VIDEO_EXTS: &[&str] = &[
    "mkv", "mp4", "m4v", "avi", "mov", "ts", "m2ts", "webm", "wmv",
];
const AUDIO_EXTS: &[&str] = &[
    "flac", "mka", "ac3", "eac3", "aac", "m4a", "opus", "ogg", "wav", "dts", "mp3",
];
const SUB_EXTS: &[&str] = &["ass", "ssa", "srt", "vtt", "sub"];
const FONT_EXTS: &[&str] = &["ttf", "otf", "ttc", "woff", "woff2"];
const IMAGE_EXTS: &[&str] = &["jpg", "jpeg", "png", "webp"];

/// Recursively scan a single file, season folder, or series folder and build episode drafts.
pub fn scan_source(path_str: &str, mode: Option<&str>) -> Result<ScanResult, String> {
    let root = PathBuf::from(path_str.trim());
    if !root.exists() {
        return Err(format!("Путь не существует: {root:?}"));
    }

    let resolved_mode = match mode.map(str::trim).filter(|s| !s.is_empty()) {
        Some(m) => m.to_string(),
        None => {
            if root.is_file() {
                "single".to_string()
            } else {
                "season".to_string()
            }
        }
    };

    let mut files = Vec::new();
    let base_dir = if root.is_file() {
        root.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."))
    } else {
        root.clone()
    };

    if root.is_file() {
        files.push(make_discovered(&root, &base_dir)?);
    } else {
        walk_dir(&root, &base_dir, &mut files)?;
    }

    let mut videos = Vec::new();
    let mut audios = Vec::new();
    let mut subs = Vec::new();
    let mut fonts = Vec::new();
    let mut images = Vec::new();

    for f in files {
        let ext = extension_lower(&f.abs_path);
        if VIDEO_EXTS.contains(&ext.as_str()) {
            videos.push(f);
        } else if AUDIO_EXTS.contains(&ext.as_str()) {
            audios.push(f);
        } else if SUB_EXTS.contains(&ext.as_str()) {
            subs.push(f);
        } else if FONT_EXTS.contains(&ext.as_str()) {
            fonts.push(f);
        } else if IMAGE_EXTS.contains(&ext.as_str()) {
            images.push(f);
        }
    }

    // Compute median size of plausible non-sample videos to filter tiny samples cleanly.
    let mut normal_sizes: Vec<u64> = videos
        .iter()
        .filter(|v| detect_sample_reason(&v.rel_path, &v.file_name).is_none())
        .map(|v| v.size_bytes)
        .filter(|&s| s > 0)
        .collect();
    normal_sizes.sort_unstable();
    let median_video_size = if normal_sizes.is_empty() {
        0
    } else {
        normal_sizes[normal_sizes.len() / 2]
    };

    let mut skipped_samples = Vec::new();
    let mut valid_videos = Vec::new();

    for v in videos {
        let mut reason = detect_sample_reason(&v.rel_path, &v.file_name);
        if reason.is_none()
            && resolved_mode != "single"
            && normal_sizes.len() >= 3
            && median_video_size > 50 * 1024 * 1024
            && v.size_bytes < (median_video_size / 100) * 8
        {
            reason = Some("Аномально маленький размер (<8% от медианы пака)".to_string());
        }

        let parent_dirs = parent_components(&v.rel_path);
        let parsed = parse_episode_name(&v.file_name, &parent_dirs);

        if let Some(r) = reason {
            skipped_samples.push(SkippedSampleFile {
                path: v.abs_path.to_string_lossy().into_owned(),
                relative_path: v.rel_path,
                file_name: v.file_name,
                size_bytes: v.size_bytes,
                reason: r,
                season: parsed.season,
                episode: parsed.episode,
            });
        } else {
            valid_videos.push((v, parsed));
        }
    }

    // Group videos by (season, episode) when in season/series mode so alternate MKV dubs attach
    // as `alt_video_candidates` on the primary video instead of duplicating the episode!
    let mut grouped: BTreeMap<(i32, i32), Vec<(DiscoveredFile, ParsedEpisodeName)>> = BTreeMap::new();
    let mut standalone_idx = 0usize;
    for (v, p) in valid_videos {
        if resolved_mode == "single" || (p.season == 0 && p.episode == 0) {
            // Each movie/special stays its own row unless identical stem
            standalone_idx += 1;
            grouped.insert((0, -(standalone_idx as i32)), vec![(v, p)]);
        } else {
            grouped.entry((p.season, p.episode)).or_default().push((v, p));
        }
    }

    let mut episodes = Vec::new();
    let mut release_group_counts: BTreeMap<String, usize> = BTreeMap::new();

    for ((season_key, ep_key), mut group) in grouped {
        // Pick primary video: prefer files without explicit dub/vo tag in path, then larger size.
        group.sort_by(|(va, _), (vb, _)| {
            let ha = infer_track_hints_from_path(&va.rel_path);
            let hb = infer_track_hints_from_path(&vb.rel_path);
            let a_is_alt = ha.kind == "dub" || ha.kind == "vo" || ha.kind == "onevoice";
            let b_is_alt = hb.kind == "dub" || hb.kind == "vo" || hb.kind == "onevoice";
            a_is_alt
                .cmp(&b_is_alt)
                .then_with(|| vb.size_bytes.cmp(&va.size_bytes))
        });

        let (primary, parsed) = group.remove(0);
        if !parsed.release_group.is_empty() {
            *release_group_counts.entry(parsed.release_group.clone()).or_insert(0) += 1;
        }

        let primary_dir = primary
            .abs_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| base_dir.clone());

        let alt_video_candidates: Vec<ExternalSidecarFile> = group
            .into_iter()
            .map(|(alt, _)| ExternalSidecarFile {
                path: alt.abs_path.to_string_lossy().into_owned(),
                file_name: alt.file_name.clone(),
                size_bytes: alt.size_bytes,
                extension: extension_lower(&alt.abs_path),
                hints: infer_track_hints_from_path(&alt.rel_path),
            })
            .collect();

        let match_season = if season_key > 0 { season_key } else { parsed.season };
        let match_ep = if ep_key > 0 { ep_key } else { parsed.episode };

        let external_audio = audios
            .iter()
            .filter(|a| sidecar_matches_episode(a, &primary, match_season, match_ep, &resolved_mode))
            .map(|a| ExternalSidecarFile {
                path: a.abs_path.to_string_lossy().into_owned(),
                file_name: a.file_name.clone(),
                size_bytes: a.size_bytes,
                extension: extension_lower(&a.abs_path),
                hints: infer_track_hints_from_path(&a.rel_path),
            })
            .collect();

        let external_subtitles = subs
            .iter()
            .filter(|s| sidecar_matches_episode(s, &primary, match_season, match_ep, &resolved_mode))
            .map(|s| ExternalSidecarFile {
                path: s.abs_path.to_string_lossy().into_owned(),
                file_name: s.file_name.clone(),
                size_bytes: s.size_bytes,
                extension: extension_lower(&s.abs_path),
                hints: infer_track_hints_from_path(&s.rel_path),
            })
            .collect();

        let external_fonts = fonts
            .iter()
            .filter(|f| {
                f.abs_path
                    .parent()
                    .map(|p| p == primary_dir || primary_dir.starts_with(p))
                    .unwrap_or(false)
            })
            .map(|f| ExternalSidecarFile {
                path: f.abs_path.to_string_lossy().into_owned(),
                file_name: f.file_name.clone(),
                size_bytes: f.size_bytes,
                extension: extension_lower(&f.abs_path),
                hints: infer_track_hints_from_path(&f.rel_path),
            })
            .collect();

        let folder_hints = infer_track_hints_from_path(&primary.rel_path);
        let src_fingerprint = compute_fingerprint(&primary.rel_path, primary.size_bytes);
        let id = format!("ep_{}", &src_fingerprint[..12]);

        episodes.push(ScannedEpisodeDraft {
            id,
            primary_video_path: primary.abs_path.to_string_lossy().into_owned(),
            relative_path: primary.rel_path,
            file_name: primary.file_name,
            size_bytes: primary.size_bytes,
            src_fingerprint,
            parsed_title: parsed.title,
            release_group: parsed.release_group,
            quality: parsed.quality,
            season: parsed.season,
            episode: parsed.episode,
            episode_end: parsed.episode_end,
            is_pack: parsed.is_pack,
            version: parsed.version,
            folder_hints,
            external_audio,
            external_subtitles,
            external_fonts,
            alt_video_candidates,
        });
    }

    // Sort episodes deterministically by (season, episode, file_name).
    episodes.sort_by(|a, b| {
        a.season
            .cmp(&b.season)
            .then_with(|| a.episode.cmp(&b.episode))
            .then_with(|| a.file_name.to_lowercase().cmp(&b.file_name.to_lowercase()))
    });

    let artwork = classify_artwork(&images);
    let detected_release_group = release_group_counts
        .into_iter()
        .max_by_key(|(_, count)| *count)
        .map(|(rg, _)| rg)
        .unwrap_or_default();

    Ok(ScanResult {
        root_path: root.to_string_lossy().into_owned(),
        mode: resolved_mode,
        episodes,
        skipped_samples,
        artwork,
        detected_release_group,
    })
}

fn walk_dir(dir: &Path, base: &Path, out: &mut Vec<DiscoveredFile>) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("Не удалось прочитать каталог {dir:?}: {e}"))?;
    let mut children: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|ent| ent.path()))
        .collect();
    children.sort();

    for p in children {
        let name = p
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("");
        if name.starts_with('.') || name.eq_ignore_ascii_case("@eaDir") {
            continue;
        }
        if p.is_dir() {
            // Skip dedicated sample/trailer directories
            let lower = name.to_ascii_lowercase();
            if matches!(
                lower.as_str(),
                "sample" | "samples" | "trailer" | "trailers" | "extras" | "bonus"
            ) {
                continue;
            }
            walk_dir(&p, base, out)?;
        } else if p.is_file() {
            if let Ok(disc) = make_discovered(&p, base) {
                out.push(disc);
            }
        }
    }
    Ok(())
}

fn make_discovered(abs: &Path, base: &Path) -> Result<DiscoveredFile, String> {
    let meta = fs::metadata(abs).map_err(|e| e.to_string())?;
    let file_name = abs
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_string();
    let stem = abs
        .file_stem()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_string();
    let rel_path = abs
        .strip_prefix(base)
        .unwrap_or(abs)
        .to_string_lossy()
        .replace('\\', "/");
    Ok(DiscoveredFile {
        abs_path: abs.to_path_buf(),
        rel_path,
        file_name,
        stem,
        size_bytes: meta.len(),
    })
}

fn extension_lower(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn parent_components(rel_path: &str) -> Vec<String> {
    let normalized = rel_path.replace('\\', "/");
    let mut parts: Vec<&str> = normalized.split('/').filter(|s| !s.is_empty()).collect();
    if !parts.is_empty() {
        parts.pop(); // drop filename
    }
    parts.into_iter().map(str::to_string).collect()
}

/// Detect known sample/trailer/OP/ED/junk filenames (including Nyaa hash `1129381`).
pub fn detect_sample_reason(rel_path: &str, file_name: &str) -> Option<String> {
    let lower_path = rel_path.to_ascii_lowercase();
    let lower_name = file_name.to_ascii_lowercase();

    // Exact Nyaa sample hash
    if lower_name.contains("1129381") {
        return Some("Сэмпл (1129381)".to_string());
    }

    let keywords: &[(&str, &str)] = &[
        ("sample", "Сэмпл"),
        ("сэмпл", "Сэмпл"),
        ("trailer", "Трейлер"),
        ("трейлер", "Трейлер"),
        ("teaser", "Тизер"),
        ("promo", "Промо"),
        ("ncop", "OP без субтитров (NCOP)"),
        ("nced", "ED без субтитров (NCED)"),
        ("creditless", "OP/ED без субтитров"),
        ("clean opening", "Clean Opening"),
        ("clean ending", "Clean Ending"),
        ("menu", "Меню диска"),
    ];

    for &(kw, label) in keywords {
        if has_word_token(&lower_name, kw) {
            return Some(label.to_string());
        }
    }

    for seg in lower_path.split('/') {
        if matches!(seg, "sample" | "samples" | "trailer" | "trailers" | "bonus" | "extras") {
            return Some(format!("В служебной папке ({seg})"));
        }
    }
    None
}

fn has_word_token(haystack: &str, needle: &str) -> bool {
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(needle) {
        let abs = start + pos;
        let before_ok = abs == 0
            || !haystack[..abs]
                .chars()
                .next_back()
                .map(|c| c.is_ascii_alphanumeric())
                .unwrap_or(false);
        let after_idx = abs + needle.len();
        let after_ok = after_idx >= haystack.len()
            || !haystack[after_idx..]
                .chars()
                .next()
                .map(|c| c.is_ascii_alphanumeric())
                .unwrap_or(false);
        if before_ok && after_ok {
            return true;
        }
        start = abs + 1;
    }
    false
}

/// Parse anime and standard filenames:
/// - `[SubsPlease] Frieren - 01 (1080p) [ABCD1234].mkv`
/// - `[Group] Title - 01v2.5 [1080p].mkv`
/// - `[Group] Title S01E01-E02 [1080p].mkv`
/// - `Season 02/05.mkv`
/// - `2x07.mkv`
/// - `01 - Name.mkv`
/// - Movie files -> `season: 0, episode: 0`
pub fn parse_episode_name(file_name: &str, parent_dirs: &[String]) -> ParsedEpisodeName {
    let stem = strip_extension(file_name);

    // Extract leading `[ReleaseGroup]`
    let (release_group, rest) = extract_leading_group(stem);

    // Extract trailing `[CRC32]` / `(1080p)` quality
    let quality = extract_quality(stem);
    let cleaned = strip_brackets_and_parens(rest);

    // Detect season hint from parent directory (`Season 2`, `S02`, `Сезон 2`)
    let dir_season = parent_dirs.iter().rev().find_map(|d| parse_season_from_dir(d));

    // Pattern 1: SxxEyy(-Ezz | -zz)
    if let Some((s, e, end_e, title)) = parse_sxx_eyy(&cleaned) {
        return ParsedEpisodeName {
            title,
            release_group,
            quality,
            season: s,
            episode: e,
            episode_end: end_e,
            is_pack: end_e.is_some(),
            version: extract_version_tag(stem),
        };
    }

    // Pattern 2: 1x05
    if let Some((s, e, title)) = parse_nxnn(&cleaned) {
        return ParsedEpisodeName {
            title,
            release_group,
            quality,
            season: s,
            episode: e,
            episode_end: None,
            is_pack: false,
            version: extract_version_tag(stem),
        };
    }

    // Pattern 3: Anime dash form `Title - 01`, `Title - 01v2`, `Title - 01.5`, `Title - 01-02`
    if let Some((title, ep, end_ep, ver)) = parse_anime_dash(&cleaned) {
        let season = dir_season.unwrap_or(1);
        return ParsedEpisodeName {
            title,
            release_group,
            quality,
            season,
            episode: ep,
            episode_end: end_ep,
            is_pack: end_ep.is_some(),
            version: ver,
        };
    }

    // Pattern 4: Leading episode number `01.mkv`, `01 - Title.mkv`, `01v2.mkv`, `01.5 Title.mkv`
    if let Some((ep, end_ep, ver, title)) = parse_leading_episode(&cleaned, parent_dirs) {
        let season = dir_season.unwrap_or(1);
        return ParsedEpisodeName {
            title,
            release_group,
            quality,
            season,
            episode: ep,
            episode_end: end_ep,
            is_pack: end_ep.is_some(),
            version: ver,
        };
    }

    // Pattern 5: Bare number `01.mkv` / `01v2.mkv` / `01-02.mkv`
    if let Some((ep, end_ep, ver)) = parse_bare_episode(&cleaned) {
        let season = dir_season.unwrap_or(1);
        let title = parent_dirs
            .last()
            .cloned()
            .unwrap_or_else(|| cleaned.clone());
        return ParsedEpisodeName {
            title,
            release_group,
            quality,
            season,
            episode: ep,
            episode_end: end_ep,
            is_pack: end_ep.is_some(),
            version: ver,
        };
    }

    // Default: standalone movie / special
    ParsedEpisodeName {
        title: cleaned,
        release_group,
        quality,
        season: 0,
        episode: 0,
        episode_end: None,
        is_pack: false,
        version: 1,
    }
}

fn strip_extension(file_name: &str) -> &str {
    match file_name.rfind('.') {
        Some(idx) if idx > 0 => &file_name[..idx],
        _ => file_name,
    }
}

fn extract_leading_group(stem: &str) -> (String, &str) {
    let trimmed = stem.trim();
    if let Some(after_open) = trimmed.strip_prefix('[') {
        if let Some(close) = after_open.find(']') {
            let group = after_open[..close].trim();
            // Ignore pure resolution/codec brackets like `[1080p]`
            if !group.is_empty() && !looks_like_quality_or_hash(group) {
                return (group.to_string(), after_open[close + 1..].trim());
            }
        }
    }
    (String::new(), trimmed)
}

fn looks_like_quality_or_hash(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    l.ends_with('p')
        || l == "4k"
        || l == "uhd"
        || l == "bd"
        || l == "bdrip"
        || l == "web-dl"
        || l == "webrip"
        || l == "hevc"
        || l == "x265"
        || l == "avc"
        || l == "x264"
        || (s.len() == 8 && s.chars().all(|c| c.is_ascii_hexdigit()))
}

fn extract_quality(stem: &str) -> String {
    let lower = stem.to_ascii_lowercase();
    for token in ["2160p", "4k", "1080p", "1080i", "720p", "480p", "576p"] {
        if lower.contains(token) {
            return if token == "4k" {
                "2160p".to_string()
            } else {
                token.to_string()
            };
        }
    }
    String::new()
}

fn strip_brackets_and_parens(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut bracket_depth = 0usize;
    let mut paren_depth = 0usize;
    for ch in s.chars() {
        match ch {
            '[' => bracket_depth += 1,
            ']' => bracket_depth = bracket_depth.saturating_sub(1),
            '(' => paren_depth += 1,
            ')' => paren_depth = paren_depth.saturating_sub(1),
            _ if bracket_depth == 0 && paren_depth == 0 => out.push(ch),
            _ => {}
        }
    }
    let mut collapsed = String::with_capacity(out.len());
    let mut prev_space = false;
    for ch in out.chars() {
        if ch == '_' {
            if !prev_space {
                collapsed.push(' ');
                prev_space = true;
            }
        } else if ch.is_whitespace() {
            if !prev_space {
                collapsed.push(' ');
                prev_space = true;
            }
        } else {
            collapsed.push(ch);
            prev_space = false;
        }
    }
    collapsed
        .trim()
        .trim_matches(|c: char| c == '-' || c == '—' || c == '–' || c == ' ')
        .to_string()
}

fn parse_season_from_dir(dir: &str) -> Option<i32> {
    let lower = dir.to_ascii_lowercase();
    for prefix in ["season ", "season_", "season-", "s0", "s", "сезон ", "сезон_", "сезон-"] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            let digits: String = rest
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if let Ok(n) = digits.parse::<i32>() {
                if (1..=99).contains(&n) {
                    return Some(n);
                }
            }
        }
    }
    None
}

fn extract_version_tag(s: &str) -> u32 {
    let lower = s.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    for i in 1..bytes.len() {
        if bytes[i] == b'v' && bytes[i - 1].is_ascii_digit() {
            let rest = &lower[i + 1..];
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(v) = digits.parse::<u32>() {
                if (2..=9).contains(&v) {
                    return v;
                }
            }
        }
    }
    1
}

fn parse_sxx_eyy(s: &str) -> Option<(i32, i32, Option<i32>, String)> {
    let lower = s.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut i = 0;
    while i + 4 < bytes.len() {
        let s_ok = bytes[i] == b's' || s.get(i..i + 2) == Some("се");
        if s_ok {
            let s_start = if bytes[i] == b's' { i + 1 } else { i + 4 };
            let s_digits: String = lower[s_start..]
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if !s_digits.is_empty() && s_digits.len() <= 2 {
                let after_s = s_start + s_digits.len();
                let rem = lower[after_s..].trim_start();
                if rem.starts_with('e') || rem.starts_with('х') || rem.starts_with('x') {
                    let e_char_len = rem.chars().next().unwrap().len_utf8();
                    let after_e = after_s + (lower[after_s..].len() - rem.len()) + e_char_len;
                    let e_digits: String = lower[after_e..]
                        .chars()
                        .take_while(|c| c.is_ascii_digit())
                        .collect();
                    if !e_digits.is_empty() && e_digits.len() <= 4 {
                        if let (Ok(season), Ok(ep)) = (s_digits.parse::<i32>(), e_digits.parse::<i32>()) {
                            let mut end_ep = None;
                            let mut end_pos = after_e + e_digits.len();
                            let tail = &lower[end_pos..];
                            // Check multi-episode pack `S01E01-E02` or `S01E01-02`
                            let pack_trimmed = tail.trim_start();
                            if let Some(after_dash) = pack_trimmed.strip_prefix('-') {
                                let after_dash = after_dash.trim_start();
                                let after_opt_e = after_dash.strip_prefix('e').unwrap_or(after_dash);
                                let end_digits: String = after_opt_e
                                    .chars()
                                    .take_while(|c| c.is_ascii_digit())
                                    .collect();
                                if !end_digits.is_empty() && end_digits.len() <= 4 {
                                    if let Ok(parsed_end) = end_digits.parse::<i32>() {
                                        if parsed_end > ep {
                                            end_ep = Some(parsed_end);
                                            end_pos = lower.len() - after_opt_e.len() + end_digits.len();
                                        }
                                    }
                                }
                            }
                            let before = s[..i].trim().trim_matches(|c: char| c == '-' || c == '—' || c == ' ');
                            let after = s[end_pos..]
                                .trim()
                                .trim_start_matches(|c: char| c == '-' || c == '—' || c == ' ');
                            let title = if !after.is_empty() && after.len() > before.len() {
                                after.to_string()
                            } else if !before.is_empty() {
                                before.to_string()
                            } else {
                                after.to_string()
                            };
                            return Some((season, ep, end_ep, title));
                        }
                    }
                }
            }
        }
        i += 1;
    }
    None
}

fn parse_nxnn(s: &str) -> Option<(i32, i32, String)> {
    let bytes = s.as_bytes();
    for i in 0..bytes.len() {
        if bytes[i].is_ascii_digit() && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric()) {
            let s_digits: String = s[i..].chars().take_while(|c| c.is_ascii_digit()).collect();
            if s_digits.len() == 1 {
                let after_x = i + 1;
                if after_x + 2 <= bytes.len()
                    && (bytes[after_x] == b'x' || bytes[after_x] == b'X')
                    && bytes[after_x + 1].is_ascii_digit()
                {
                    let e_digits: String = s[after_x + 1..]
                        .chars()
                        .take_while(|c| c.is_ascii_digit())
                        .collect();
                    if e_digits.len() == 2 || e_digits.len() == 3 {
                        if let (Ok(season), Ok(ep)) = (s_digits.parse::<i32>(), e_digits.parse::<i32>()) {
                            let after = s[after_x + 1 + e_digits.len()..]
                                .trim()
                                .trim_start_matches(|c: char| c == '-' || c == '—' || c == ' ');
                            let before = s[..i]
                                .trim()
                                .trim_end_matches(|c: char| c == '-' || c == '—' || c == ' ');
                            let title = if !after.is_empty() {
                                after.to_string()
                            } else {
                                before.to_string()
                            };
                            return Some((season, ep, title));
                        }
                    }
                }
            }
        }
    }
    None
}

fn parse_anime_dash(s: &str) -> Option<(String, i32, Option<i32>, u32)> {
    // Find last ` - ` separator where the right side starts with an episode token (`01`, `01v2`, `01.5`, `01-02`)
    let parts: Vec<&str> = s.split(" - ").collect();
    if parts.len() < 2 {
        return None;
    }
    for split_idx in (1..parts.len()).rev() {
        let candidate = parts[split_idx].trim();
        if let Some((ep, end_ep, ver, leftover)) = parse_episode_token(candidate) {
            let mut title_parts: Vec<&str> = parts[..split_idx].to_vec();
            if !leftover.is_empty() {
                title_parts.push(&leftover);
            }
            let title = title_parts.join(" - ").trim().to_string();
            return Some((title, ep, end_ep, ver));
        }
    }
    None
}

fn parse_leading_episode(s: &str, _parent_dirs: &[String]) -> Option<(i32, Option<i32>, u32, String)> {
    let trimmed = s.trim();
    let (ep, end_ep, ver, leftover) = parse_episode_token(trimmed)?;
    // Only accept 1..=3 digits at start to avoid confusing years like `2024 Movie` as episode 2024
    if !(0..=999).contains(&ep) {
        return None;
    }
    let title = leftover
        .trim_start_matches(|c: char| c == '-' || c == '—' || c == '–' || c == ':' || c == ' ')
        .trim()
        .to_string();
    Some((ep, end_ep, ver, title))
}

fn parse_bare_episode(s: &str) -> Option<(i32, Option<i32>, u32)> {
    let trimmed = s.trim();
    let (ep, end_ep, ver, leftover) = parse_episode_token(trimmed)?;
    if leftover.is_empty() && (0..=999).contains(&ep) {
        return Some((ep, end_ep, ver));
    }
    None
}

/// Parse episode token at the start of `s`:
/// `01`, `01v2`, `01.5`, `01v2.5`, `01-02`, `01-02v2`
fn parse_episode_token(s: &str) -> Option<(i32, Option<i32>, u32, String)> {
    let trimmed = s.trim();
    let digits: String = trimmed.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() || digits.len() > 3 {
        return None;
    }
    let base = digits.parse::<i32>().ok()?;
    let mut rest = &trimmed[digits.len()..];
    let mut version = 1u32;

    // Optional version suffix `v2`
    if let Some(after_v) = rest.strip_prefix('v').or_else(|| rest.strip_prefix('V')) {
        let v_digits: String = after_v.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !v_digits.is_empty() && v_digits.len() == 1 {
            if let Ok(v) = v_digits.parse::<u32>() {
                version = v;
                rest = &after_v[1..];
            }
        }
    }

    // Optional half-episode `.5` (store as special/decimal? Keep floor episode + suffix in title? Or handle `.`)
    let mut half_suffix = String::new();
    if let Some(after_dot) = rest.strip_prefix('.') {
        let frac: String = after_dot.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !frac.is_empty() && frac.len() <= 2 {
            half_suffix = format!(".{frac}");
            rest = &after_dot[frac.len()..];
        }
    }

    // Optional range `-02` or `-E02`
    let mut end_ep = None;
    let rest_trim = rest.trim_start();
    if let Some(after_dash) = rest_trim.strip_prefix('-') {
        let after_dash = after_dash.trim_start();
        let after_e = after_dash
            .strip_prefix('E')
            .or_else(|| after_dash.strip_prefix('e'))
            .unwrap_or(after_dash);
        let end_digits: String = after_e.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !end_digits.is_empty() && end_digits.len() <= 3 {
            if let Ok(end_val) = end_digits.parse::<i32>() {
                if end_val > base {
                    end_ep = Some(end_val);
                    rest = &after_e[end_digits.len()..];
                }
            }
        }
    }

    // Remaining text after separator or space
    let leftover = rest
        .trim_start_matches(|c: char| c == '-' || c == '—' || c == '–' || c == ':' || c == ' ')
        .trim()
        .to_string();

    let final_leftover = if !half_suffix.is_empty() {
        if leftover.is_empty() {
            format!("Часть {digits}{half_suffix}")
        } else {
            format!("{leftover} ({digits}{half_suffix})")
        }
    } else {
        leftover
    };

    Some((base, end_ep, version, final_leftover))
}

/// Infer language, track kind, human label, and flags from folder path and filename
/// (e.g. `Voices/AniLibria/01.flac`, `Subs/Rus [Full].ass`, `Signs/01.ass`).
pub fn infer_track_hints_from_path(rel_path: &str) -> TrackPathHints {
    let lower = rel_path.to_ascii_lowercase();
    let mut language = String::from("und");
    let mut kind = String::new();
    let mut flags = Vec::new();
    let mut label = String::new();
    let mut confidence = 0u8;

    // Language detection (priority order)
    if contains_any(&lower, &["anilibria", "anidub", "studio band", "dream cast", "shiza", "jam", "anistar", "jaskier", "rudub", "dub_ru", "_ru.", ".ru.", "rus", "russian", "рус"]) {
        language = "ru".to_string();
        confidence = confidence.max(80);
    } else if contains_any(&lower, &["_ja.", ".ja.", "jpn", "japanese", "яп", "orig", "original", "субтитр"]) {
        language = "ja".to_string();
        confidence = confidence.max(65);
    } else if contains_any(&lower, &["_en.", ".en.", "eng", "english", "англ"]) {
        language = "en".to_string();
        confidence = confidence.max(80);
    } else if contains_any(&lower, &["_uk.", ".uk.", "ukr", "укр"]) {
        language = "uk".to_string();
        confidence = confidence.max(80);
    } else if contains_any(&lower, &["_de.", ".de.", "ger"]) {
        language = "de".to_string();
        confidence = confidence.max(75);
    } else if contains_any(&lower, &["_fr.", ".fr.", "fre"]) {
        language = "fr".to_string();
        confidence = confidence.max(75);
    } else if contains_any(&lower, &["_ko.", ".ko.", "kor"]) {
        language = "ko".to_string();
        confidence = confidence.max(75);
    } else if contains_any(&lower, &["_zh.", ".zh.", "chi"]) {
        language = "zh".to_string();
        confidence = confidence.max(75);
    } else if lower.contains("ru") {
        language = "ru".to_string();
        confidence = confidence.max(60);
    }

    // Kind & flags detection
    if lower.contains("anilibria") {
        kind = "dub".to_string();
        flags = vec!["dub".to_string(), "studio_dub".to_string()];
        label = "Дубляж (AniLibria)".to_string();
        language = "ru".to_string();
        confidence = 95;
    } else if lower.contains("anidub") {
        kind = "dub".to_string();
        flags = vec!["dub".to_string(), "studio_dub".to_string()];
        label = "Дубляж (AniDub)".to_string();
        language = "ru".to_string();
        confidence = 95;
    } else if lower.contains("studio band") {
        kind = "vo".to_string();
        flags = vec!["voice".to_string()];
        label = "Многоголосый (Studio Band)".to_string();
        language = "ru".to_string();
        confidence = 90;
    } else if lower.contains("dream cast") {
        kind = "vo".to_string();
        flags = vec!["voice".to_string()];
        label = "Многоголосый (Dream Cast)".to_string();
        language = "ru".to_string();
        confidence = 90;
    } else if lower.contains("shiza") {
        kind = "dub".to_string();
        flags = vec!["dub".to_string(), "studio_dub".to_string()];
        label = "Дубляж (SHIZA)".to_string();
        language = "ru".to_string();
        confidence = 90;
    } else if lower.contains("anistar") {
        kind = "vo".to_string();
        flags = vec!["voice".to_string()];
        label = "Многоголосый (AniStar)".to_string();
        language = "ru".to_string();
        confidence = 90;
    } else if lower.contains("dub") || lower.contains("дубляж") {
        kind = "dub".to_string();
        flags = vec!["dub".to_string()];
        label = "Дубляж".to_string();
    } else if contains_any(&lower, &["mvo", "многоголос", "vo", "voice", "озвуч"]) {
        kind = "vo".to_string();
        flags = vec!["voice".to_string()];
        label = "Многоголосый".to_string();
    } else if contains_any(&lower, &["onevoice", "avo", "одноголос"]) {
        kind = "onevoice".to_string();
        flags = vec!["one_voice".to_string()];
        label = "Одноголосый".to_string();
    } else if contains_any(&lower, &["signs", "надписи", "songs"]) {
        kind = "signs".to_string();
        flags = vec!["signs".to_string()];
        label = "Надписи и песни".to_string();
    } else if contains_any(&lower, &["forced", "форс"]) {
        kind = "forced".to_string();
        flags = vec!["forced".to_string()];
        label = "Форсированные".to_string();
    } else if contains_any(&lower, &["comment", "коммент"]) {
        kind = "comment".to_string();
        flags = vec!["commentary".to_string()];
        label = "Комментарий".to_string();
    } else if contains_any(&lower, &["orig", "original"]) {
        kind = "orig".to_string();
        flags = vec!["original".to_string()];
        if language == "und" {
            language = "ja".to_string();
        }
        label = "Оригинал".to_string();
    }

    TrackPathHints {
        language,
        kind,
        label,
        flags,
        confidence,
    }
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
}

fn sidecar_matches_episode(
    sidecar: &DiscoveredFile,
    primary: &DiscoveredFile,
    season: i32,
    episode: i32,
    mode: &str,
) -> bool {
    if mode == "single" {
        return true;
    }
    // Exact stem match (e.g. `Movie.en.srt` matching `Movie.mkv`)
    let s_lower = sidecar.stem.to_ascii_lowercase();
    let p_lower = primary.stem.to_ascii_lowercase();
    if s_lower == p_lower
        || s_lower.starts_with(&format!("{p_lower}."))
        || s_lower.starts_with(&format!("{p_lower} "))
    {
        return true;
    }

    let parsed = parse_episode_name(&sidecar.file_name, &parent_components(&sidecar.rel_path));
    if parsed.episode > 0 {
        if episode > 0 {
            return parsed.episode == episode && (parsed.season == season || parsed.season == 1 || season == 1);
        }
        return false;
    }

    // Match simple episode number token in filename stem (`01`, `01v2`, `ep01`, `- 01`)
    if episode > 0 && season > 0 {
        let tag = format!("{episode:02}");
        let tag1 = episode.to_string();
        if has_numeric_episode_token(&s_lower, &tag)
            || has_numeric_episode_token(&s_lower, &format!("s{season:02}e{tag}"))
            || has_numeric_episode_token(&s_lower, &format!("e{tag}"))
            || (episode < 10 && has_numeric_episode_token(&s_lower, &tag1))
        {
            return true;
        }
    }
    false
}

fn has_numeric_episode_token(haystack: &str, token: &str) -> bool {
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(token) {
        let abs = start + pos;
        let before_ok = abs == 0
            || !haystack[..abs]
                .chars()
                .next_back()
                .map(|c| c.is_ascii_digit())
                .unwrap_or(false);
        let after_idx = abs + token.len();
        let after_ok = after_idx >= haystack.len()
            || !haystack[after_idx..]
                .chars()
                .next()
                .map(|c| c.is_ascii_digit())
                .unwrap_or(false);
        if before_ok && after_ok {
            return true;
        }
        start = abs + 1;
    }
    false
}

fn classify_artwork(images: &[DiscoveredFile]) -> Vec<ScannedArtworkFile> {
    let mut out: Vec<ScannedArtworkFile> = images
        .iter()
        .filter_map(|img| {
            let lower = img.stem.to_ascii_lowercase();
            let kind = if lower.contains("poster") || lower.contains("cover") || lower == "folder" {
                "poster"
            } else if lower.contains("backdrop") || lower.contains("fanart") || lower.contains("banner") {
                "backdrop"
            } else if lower.starts_with("season") {
                "season_poster"
            } else {
                return None;
            };
            Some(ScannedArtworkFile {
                path: img.abs_path.to_string_lossy().into_owned(),
                file_name: img.file_name.clone(),
                kind: kind.to_string(),
                size_bytes: img.size_bytes,
            })
        })
        .collect();
    out.sort_by(|a, b| a.kind.cmp(&b.kind).then_with(|| a.file_name.cmp(&b.file_name)));
    out
}

fn compute_fingerprint(rel_path: &str, size_bytes: u64) -> String {
    let mut hasher = Sha256::new();
    hasher.update(rel_path.as_bytes());
    hasher.update(b":");
    hasher.update(size_bytes.to_string().as_bytes());
    format!("{:x}", hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_anime_v2_half_and_multi_packs() {
        let p1 = parse_episode_name(
            "[SubsPlease] Sousou no Frieren - 03 (1080p) [A1B2C3D4].mkv",
            &["Season 1".to_string()],
        );
        assert_eq!(p1.release_group, "SubsPlease");
        assert_eq!(p1.season, 1);
        assert_eq!(p1.episode, 3);
        assert_eq!(p1.episode_end, None);
        assert_eq!(p1.quality, "1080p");

        let p2 = parse_episode_name("[Group] Anime Title - 01v2 [720p].mkv", &[]);
        assert_eq!(p2.episode, 1);
        assert_eq!(p2.version, 2);

        let p3 = parse_episode_name("[Group] Anime Title - 07.5 [1080p].mkv", &[]);
        assert_eq!(p3.episode, 7);
        assert!(
            p3.title.contains("07.5"),
            "expected 07.5 in p3.title, got {:?} (p3={p3:?})",
            p3.title
        );

        let p4 = parse_episode_name("Show S01E01-E02 [1080p].mkv", &[]);
        assert_eq!(p4.season, 1);
        assert_eq!(p4.episode, 1);
        assert_eq!(p4.episode_end, Some(2));
        assert!(p4.is_pack);

        let p5 = parse_episode_name("01.mkv", &["Season 2".to_string()]);
        assert_eq!(p5.season, 2);
        assert_eq!(p5.episode, 1);

        let p6 = parse_episode_name("Inception.2010.2160p.mkv", &[]);
        assert_eq!(p6.season, 0);
        assert_eq!(p6.episode, 0);
        assert_eq!(p6.quality, "2160p");
    }

    #[test]
    fn scans_complex_anime_pack_with_alt_video_and_samples() {
        let tmp = std::env::temp_dir().join(format!("seans-scan-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("Voices").join("AniLibria")).unwrap();
        fs::create_dir_all(tmp.join("Subs")).unwrap();

        fs::write(tmp.join("[SubsPlease] Frieren - 01 [1080p].mkv"), vec![0u8; 100_000]).unwrap();
        fs::write(tmp.join("[AniLibria] Frieren - 01 [1080p].mkv"), vec![0u8; 90_000]).unwrap();
        fs::write(tmp.join("[SubsPlease] Frieren - 02 [1080p].mkv"), vec![0u8; 100_000]).unwrap();
        fs::write(tmp.join("1129381.mkv"), vec![0u8; 10_000]).unwrap();
        fs::write(tmp.join("Voices/AniLibria/02.flac"), vec![0u8; 10_000]).unwrap();
        fs::write(tmp.join("Subs/Frieren - 01 rus.ass"), b"[Script Info]\n").unwrap();
        fs::write(tmp.join("poster.jpg"), b"jpg").unwrap();

        let res = scan_source(&tmp.to_string_lossy(), Some("series")).unwrap();
        assert_eq!(res.episodes.len(), 2);
        assert_eq!(res.skipped_samples.len(), 1);
        assert_eq!(res.skipped_samples[0].file_name, "1129381.mkv");
        assert_eq!(res.artwork.len(), 1);
        assert_eq!(res.detected_release_group, "SubsPlease");

        // Ep 1 must have primary + 1 alt video candidate + 1 external sub
        let ep1 = &res.episodes[0];
        assert_eq!(ep1.episode, 1);
        assert_eq!(ep1.alt_video_candidates.len(), 1);
        assert_eq!(ep1.external_subtitles.len(), 1);

        // Ep 2 must have external AniLibria FLAC
        let ep2 = &res.episodes[1];
        assert_eq!(ep2.episode, 2);
        assert_eq!(ep2.external_audio.len(), 1);
        assert_eq!(ep2.external_audio[0].hints.language, "ru");

        let _ = fs::remove_dir_all(&tmp);
    }
}
