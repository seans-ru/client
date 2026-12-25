use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter};

/// Pinned FFmpeg-Builds Windows x64 GPL shared `.zip` release.
/// Keep SHA-256 in sync when rotating the pinned build.
pub const PINNED_FFMPEG_URL: &str = "https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/autobuild-2026-12-22-12-44/ffmpeg-N-130566-g43ba638651-win64-gpl-shared.zip";
pub const PINNED_FFMPEG_SHA256: &str = "2765d16f165c9701ac8220704cee2f75b65358a100b246bd6263c36bb273f79f";

pub const DOWNLOAD_EVENT: &str = "studio://ffmpeg-download";
pub const LEGACY_DOWNLOAD_EVENT: &str = "admin://ffmpeg-download";

static FETCH_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadProgress {
    pub downloaded: u64,
    pub total: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FfmpegPaths {
    pub available: bool,
    pub ffmpeg_path: String,
    pub ffprobe_path: String,
    pub version: String,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EncoderCapability {
    pub name: String,
    pub label: String,
    pub is_gpu: bool,
    pub is_hevc: bool,
    pub compiled_in: bool,
    pub smoke_ok: bool,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioEnvironment {
    pub available: bool,
    pub ffmpeg_path: Option<String>,
    pub ffprobe_path: Option<String>,
    pub version: Option<String>,
    pub source: Option<String>,
    pub has_zscale: bool,
    pub has_tonemap: bool,
    pub has_deband: bool,
    pub has_libplacebo: bool,
    pub has_libwebp: bool,
    pub encoders: Vec<EncoderCapability>,
    pub cache_dir: String,
    pub state_dir: String,
}

#[derive(Debug, Clone)]
struct EncoderMeta {
    name: &'static str,
    label: &'static str,
    is_gpu: bool,
    is_hevc: bool,
    smoke_args: &'static [&'static str],
}

const ENCODERS: &[EncoderMeta] = &[
    EncoderMeta {
        name: "libx264",
        label: "CPU · libx264 (H.264)",
        is_gpu: false,
        is_hevc: false,
        smoke_args: &["-preset", "ultrafast", "-pix_fmt", "yuv420p"],
    },
    EncoderMeta {
        name: "h264_nvenc",
        label: "NVIDIA NVENC (H.264)",
        is_gpu: true,
        is_hevc: false,
        smoke_args: &["-preset", "p1", "-pix_fmt", "yuv420p"],
    },
    EncoderMeta {
        name: "h264_qsv",
        label: "Intel Quick Sync (H.264)",
        is_gpu: true,
        is_hevc: false,
        smoke_args: &["-preset", "veryfast", "-pix_fmt", "nv12"],
    },
    EncoderMeta {
        name: "h264_amf",
        label: "AMD AMF (H.264)",
        is_gpu: true,
        is_hevc: false,
        smoke_args: &["-quality", "speed", "-pix_fmt", "yuv420p"],
    },
    EncoderMeta {
        name: "libx265",
        label: "CPU · libx265 (HEVC)",
        is_gpu: false,
        is_hevc: true,
        smoke_args: &["-preset", "ultrafast", "-pix_fmt", "yuv420p"],
    },
    EncoderMeta {
        name: "hevc_nvenc",
        label: "NVIDIA NVENC (HEVC)",
        is_gpu: true,
        is_hevc: true,
        smoke_args: &["-preset", "p1", "-pix_fmt", "p010le"],
    },
    EncoderMeta {
        name: "hevc_qsv",
        label: "Intel Quick Sync (HEVC)",
        is_gpu: true,
        is_hevc: true,
        smoke_args: &["-preset", "veryfast", "-pix_fmt", "nv12"],
    },
    EncoderMeta {
        name: "hevc_amf",
        label: "AMD AMF (HEVC)",
        is_gpu: true,
        is_hevc: true,
        smoke_args: &["-quality", "speed", "-pix_fmt", "yuv420p"],
    },
];

/// `%LOCALAPPDATA%\ru.tedeshi.seans\ffmpeg` — user-writable binary home.
pub fn local_ffmpeg_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .map(|base| base.join("ru.tedeshi.seans").join("ffmpeg"))
}

/// `%LOCALAPPDATA%\ru.tedeshi.seans\studio-state` — persistent pipeline checkpoints.
pub fn local_studio_state_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .map(|base| base.join("ru.tedeshi.seans").join("studio-state"))
}

/// Default local SSD cache directory for staged episode artifacts.
pub fn default_cache_dir() -> PathBuf {
    std::env::temp_dir().join("seans-studio")
}

/// Hide spawned console windows on Windows so ffmpeg/ffprobe never flash cmd boxes.
pub fn configure_no_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
}

fn exe_name(base: &str) -> String {
    if cfg!(windows) {
        format!("{base}.exe")
    } else {
        base.to_string()
    }
}

/// Locate `ffmpeg` and `ffprobe` in priority order:
/// 1. `%LOCALAPPDATA%\ru.tedeshi.seans\ffmpeg\{ffmpeg,ffprobe}.exe`
/// 2. `custom_path` (either a directory or a path to `ffmpeg(.exe)`)
/// 3. System `PATH`
pub fn locate_ffmpeg(custom_path: Option<&str>) -> Result<FfmpegPaths, String> {
    // 1. Local appdata directory
    if let Some(dir) = local_ffmpeg_dir() {
        let ff = dir.join(exe_name("ffmpeg"));
        let fp = dir.join(exe_name("ffprobe"));
        if ff.is_file() && fp.is_file() {
            let version = query_ffmpeg_version(&ff).unwrap_or_else(|_| "ffmpeg".to_string());
            return Ok(FfmpegPaths {
                available: true,
                ffmpeg_path: ff.to_string_lossy().into_owned(),
                ffprobe_path: fp.to_string_lossy().into_owned(),
                version,
                source: "local_appdata".to_string(),
            });
        }
    }

    // 2. Custom path supplied by user
    if let Some(raw) = custom_path.map(str::trim).filter(|s| !s.is_empty()) {
        if raw.contains('\0') {
            return Err("Некорректный путь к FFmpeg".to_string());
        }
        let candidate = PathBuf::from(raw);
        if !candidate.is_absolute() {
            return Err("Укажите абсолютный путь к ffmpeg или каталогу FFmpeg".to_string());
        }
        let dir = if candidate.is_file() {
            candidate.parent().map(Path::to_path_buf)
        } else if candidate.is_dir() {
            Some(candidate)
        } else {
            None
        };
        if let Some(dir) = dir {
            let ff = dir.join(exe_name("ffmpeg"));
            let fp = dir.join(exe_name("ffprobe"));
            if ff.is_file() && fp.is_file() {
                let version =
                    query_ffmpeg_version(&ff).unwrap_or_else(|_| "ffmpeg".to_string());
                return Ok(FfmpegPaths {
                    available: true,
                    ffmpeg_path: ff.to_string_lossy().into_owned(),
                    ffprobe_path: fp.to_string_lossy().into_owned(),
                    version,
                    source: "custom".to_string(),
                });
            }
        }
    }

    // 3. System PATH
    let ff_name = exe_name("ffmpeg");
    let fp_name = exe_name("ffprobe");
    if let (Ok(ff_ver), Ok(_)) = (query_ffmpeg_version(Path::new(&ff_name)), probe_ffprobe_version(Path::new(&fp_name))) {
        return Ok(FfmpegPaths {
            available: true,
            ffmpeg_path: ff_name,
            ffprobe_path: fp_name,
            version: ff_ver,
            source: "path".to_string(),
        });
    }

    Err("FFmpeg и ffprobe не найдены. Укажите путь или скачайте сборку автоматически.".to_string())
}

fn query_ffmpeg_version(bin: &Path) -> Result<String, String> {
    let mut cmd = Command::new(bin);
    cmd.arg("-version").stdin(Stdio::null()).stderr(Stdio::piped()).stdout(Stdio::piped());
    configure_no_window(&mut cmd);
    let output = cmd.output().map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(format!("ffmpeg -version exited with {}", output.status));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    Ok(text.lines().next().unwrap_or("ffmpeg").trim().to_string())
}

fn probe_ffprobe_version(bin: &Path) -> Result<(), String> {
    let mut cmd = Command::new(bin);
    cmd.arg("-version").stdin(Stdio::null()).stderr(Stdio::piped()).stdout(Stdio::piped());
    configure_no_window(&mut cmd);
    let output = cmd.output().map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(format!("ffprobe -version exited with {}", output.status));
    }
    Ok(())
}

/// Check local ffmpeg/ffprobe, detect filters, and optionally run 1-frame GPU/CPU smoke tests.
pub fn check_environment(custom_path: Option<&str>, run_smoke: bool) -> StudioEnvironment {
    let cache_dir = default_cache_dir().to_string_lossy().into_owned();
    let state_dir = local_studio_state_dir()
        .unwrap_or_else(|| default_cache_dir().join("state"))
        .to_string_lossy()
        .into_owned();

    let paths = match locate_ffmpeg(custom_path) {
        Ok(p) => p,
        Err(_) => {
            return StudioEnvironment {
                available: false,
                ffmpeg_path: None,
                ffprobe_path: None,
                version: None,
                source: None,
                has_zscale: false,
                has_tonemap: false,
                has_deband: false,
                has_libplacebo: false,
                has_libwebp: false,
                encoders: Vec::new(),
                cache_dir,
                state_dir,
            };
        }
    };

    let ff = PathBuf::from(&paths.ffmpeg_path);
    let filters_text = run_ffmpeg_info(&ff, "-filters").unwrap_or_default();
    let encoders_text = run_ffmpeg_info(&ff, "-encoders").unwrap_or_default();

    let has_zscale = filter_available(&filters_text, "zscale");
    let has_tonemap = filter_available(&filters_text, "tonemap");
    let has_deband = filter_available(&filters_text, "deband");
    let has_libplacebo = filter_available(&filters_text, "libplacebo");
    let has_libwebp = filter_available(&filters_text, "libwebp")
        || encoders_text.contains(" libwebp ");

    let mut encoders = Vec::with_capacity(ENCODERS.len());
    for meta in ENCODERS {
        let compiled_in = encoder_listed(&encoders_text, meta.name);
        let (smoke_ok, detail) = if !compiled_in {
            (false, Some("Не включён в текущую сборку FFmpeg".to_string()))
        } else if run_smoke {
            match run_encoder_smoke_test(&ff, meta.name, meta.smoke_args) {
                Ok(()) => (true, None),
                Err(err) => (false, Some(err)),
            }
        } else {
            (true, None)
        };
        encoders.push(EncoderCapability {
            name: meta.name.to_string(),
            label: meta.label.to_string(),
            is_gpu: meta.is_gpu,
            is_hevc: meta.is_hevc,
            compiled_in,
            smoke_ok,
            detail,
        });
    }

    StudioEnvironment {
        available: true,
        ffmpeg_path: Some(paths.ffmpeg_path),
        ffprobe_path: Some(paths.ffprobe_path),
        version: Some(paths.version),
        source: Some(paths.source),
        has_zscale,
        has_tonemap,
        has_deband,
        has_libplacebo,
        has_libwebp,
        encoders,
        cache_dir,
        state_dir,
    }
}

fn run_ffmpeg_info(ffmpeg: &Path, flag: &str) -> Result<String, String> {
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-hide_banner", flag])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure_no_window(&mut cmd);
    let out = cmd.output().map_err(|e| e.to_string())?;
    let mut combined = String::from_utf8_lossy(&out.stdout).into_owned();
    combined.push_str(&String::from_utf8_lossy(&out.stderr));
    Ok(combined)
}

/// Parse `ffmpeg -hide_banner -filters` output for a filter name.
pub fn filter_available(filters_output: &str, name: &str) -> bool {
    for line in filters_output.lines() {
        let trimmed = line.trim();
        let mut parts = trimmed.split_whitespace();
        let _flags = parts.next();
        let candidate = parts.next();
        if candidate == Some(name) {
            return true;
        }
    }
    false
}

/// Parse `ffmpeg -hide_banner -encoders` output for an encoder name.
pub fn encoder_listed(encoders_output: &str, name: &str) -> bool {
    for line in encoders_output.lines() {
        let trimmed = line.trim();
        let mut parts = trimmed.split_whitespace();
        let _flags = parts.next();
        let candidate = parts.next();
        if candidate == Some(name) {
            return true;
        }
    }
    false
}

/// Real 1-frame smoke test (`color=c=black:s=320x240:d=0.1`) because `-encoders` presence != working driver.
pub fn run_encoder_smoke_test(
    ffmpeg: &Path,
    encoder: &str,
    smoke_args: &[&str],
) -> Result<(), String> {
    let mut cmd = Command::new(ffmpeg);
    cmd.args([
        "-v",
        "error",
        "-f",
        "lavfi",
        "-i",
        "color=c=black:s=320x240:d=0.1",
        "-frames:v",
        "1",
        "-c:v",
        encoder,
    ]);
    cmd.args(smoke_args);
    cmd.args(["-f", "null", "-"]);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    configure_no_window(&mut cmd);

    let out = cmd.output().map_err(|e| format!("Не удалось запустить smoke-тест {encoder}: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    let short = stderr
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("Кодек не запустился (проверьте драйвер)")
        .trim();
    Err(short.chars().take(180).collect())
}

/// Validate that an expected SHA-256 digest is a non-empty 64-character hex string (fail-closed).
pub fn validate_sha256_hex(expected: &str) -> Result<String, String> {
    let normalized = expected.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return Err("Не задан SHA-256 хэш для проверки архива FFmpeg (авто-скачивание заблокировано до пиннинга контрольной суммы)".to_string());
    }
    if normalized.len() != 64 || !normalized.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Некорректный формат SHA-256 хэша архива FFmpeg (ожидается 64 hex-символа)".to_string());
    }
    Ok(normalized)
}

/// Compute lowercase hex SHA-256 of a file on disk.
pub fn compute_sha256_file(path: &Path) -> Result<String, String> {
    let mut file = fs::File::open(path).map_err(|e| format!("Не удалось открыть файл для SHA-256: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|e| format!("Ошибка чтения файла: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

pub fn verify_sha256(path: &Path, expected: &str) -> Result<(), String> {
    let expected_trimmed = validate_sha256_hex(expected)?;
    let actual = compute_sha256_file(path)?;
    if actual != expected_trimmed {
        return Err(format!(
            "SHA-256 архива FFmpeg не совпал (ожидалось {expected_trimmed}, получено {actual})"
        ));
    }
    Ok(())
}

/// Summary of binaries extracted from a verified FFmpeg `.zip` archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedFfmpegBins {
    pub dll_count: usize,
}

/// Ensure `ffmpeg` and `ffprobe` exist locally; if missing, download the pinned BtbN `.zip`,
/// verify SHA-256 (fail-closed), extract `ffmpeg(.exe)`, `ffprobe(.exe)` and all `*.dll` from the
/// same `bin/` directory into `%LOCALAPPDATA%\ru.tedeshi.seans\ffmpeg\`, and remove temporary files.
pub fn ensure_ffmpeg(app: &AppHandle, custom_path: Option<&str>) -> Result<FfmpegPaths, String> {
    if let Ok(found) = locate_ffmpeg(custom_path) {
        return Ok(found);
    }

    let dest_dir =
        local_ffmpeg_dir().ok_or_else(|| "Не удалось определить LOCALAPPDATA".to_string())?;

    let _guard = FETCH_LOCK
        .lock()
        .map_err(|_| "Сбой внутренней блокировки загрузки FFmpeg".to_string())?;

    if let Ok(found) = locate_ffmpeg(custom_path) {
        return Ok(found);
    }

    emit_download(app, DownloadProgress { downloaded: 0, total: None });

    let work = std::env::temp_dir().join(format!("seans-ffmpeg-{}", std::process::id()));
    let result = download_and_extract(app, &dest_dir, &work);
    let _ = fs::remove_dir_all(&work);
    result?;

    locate_ffmpeg(custom_path)
}

fn emit_download(app: &AppHandle, progress: DownloadProgress) {
    let _ = app.emit(DOWNLOAD_EVENT, progress.clone());
    let _ = app.emit(LEGACY_DOWNLOAD_EVENT, progress);
}

fn download_and_extract(app: &AppHandle, dest_dir: &Path, work: &Path) -> Result<(), String> {
    // Fail closed before any network or filesystem mutation if the pinned digest is missing/invalid.
    validate_sha256_hex(PINNED_FFMPEG_SHA256)?;

    fs::create_dir_all(work).map_err(|e| format!("Не удалось создать temp-каталог FFmpeg: {e}"))?;
    let archive = work.join("ffmpeg-win64-gpl-shared.zip");

    download_archive(app, &archive, PINNED_FFMPEG_URL)?;
    verify_sha256(&archive, PINNED_FFMPEG_SHA256)?;

    let stage_dir = work.join("stage");
    let extracted = extract_ffmpeg_from_zip(&archive, &stage_dir)?;
    if cfg!(windows) && extracted.dll_count == 0 {
        return Err("В архиве FFmpeg (shared) не найдены DLL-библиотеки рядом с bin/ffmpeg.exe".to_string());
    }

    fs::create_dir_all(dest_dir)
        .map_err(|e| format!("Не удалось создать каталог FFmpeg: {e}"))?;
    copy_dir_files(&stage_dir, dest_dir)?;

    let ff = dest_dir.join(exe_name("ffmpeg"));
    let fp = dest_dir.join(exe_name("ffprobe"));
    if !ff.is_file() || !fp.is_file() {
        return Err("ffmpeg/ffprobe не найдены после распаковки архива".to_string());
    }

    // Verify the extracted shared binaries actually load their adjacent DLLs and execute.
    query_ffmpeg_version(&ff)?;
    probe_ffprobe_version(&fp)?;
    Ok(())
}

fn download_archive(app: &AppHandle, path: &Path, url: &str) -> Result<(), String> {
    let response = ureq::builder()
        .timeout_connect(Duration::from_secs(20))
        .timeout_read(Duration::from_secs(60))
        .build()
        .get(url)
        .call()
        .map_err(|e| format!("Не удалось скачать FFmpeg: {e}"))?;

    let total = response
        .header("Content-Length")
        .and_then(|v| v.parse::<u64>().ok());

    let mut reader = response.into_reader();
    let mut file =
        fs::File::create(path).map_err(|e| format!("Не удалось создать файл архива: {e}"))?;

    let mut buf = vec![0u8; 64 * 1024];
    let mut downloaded: u64 = 0;
    let mut last_emit = Instant::now() - Duration::from_secs(1);

    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("Ошибка чтения архива FFmpeg: {e}"))?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])
            .map_err(|e| format!("Ошибка записи архива FFmpeg: {e}"))?;
        downloaded += n as u64;

        if last_emit.elapsed() >= Duration::from_millis(250) {
            emit_download(app, DownloadProgress { downloaded, total });
            last_emit = Instant::now();
        }
    }

    emit_download(app, DownloadProgress { downloaded, total });
    Ok(())
}

fn copy_dir_files(src_dir: &Path, dest_dir: &Path) -> Result<(), String> {
    for entry in fs::read_dir(src_dir).map_err(|e| format!("Ошибка чтения каталога распаковки: {e}"))? {
        let entry = entry.map_err(|e| format!("Ошибка чтения каталога распаковки: {e}"))?;
        let path = entry.path();
        if path.is_file() {
            let name = entry.file_name();
            fs::copy(&path, dest_dir.join(&name))
                .map_err(|e| format!("Не удалось скопировать {}: {e}", name.to_string_lossy()))?;
        }
    }
    Ok(())
}

fn safe_zip_components(raw: &str) -> Result<Vec<String>, String> {
    if raw.is_empty() || raw.starts_with('/') || raw.starts_with('\\') {
        return Err(format!("Небезопасный путь в архиве FFmpeg: {raw}"));
    }
    let normalized = raw.replace('\\', "/");
    let mut parts = Vec::new();
    for seg in normalized.split('/') {
        if seg.is_empty() {
            continue;
        }
        if seg == "." || seg == ".." || seg.contains(':') || seg.contains('\0') {
            return Err(format!("Небезопасный путь в архиве FFmpeg: {raw}"));
        }
        parts.push(seg.to_string());
    }
    Ok(parts)
}

fn find_bin_dir_in_entries(entries: &[Vec<String>]) -> Result<(Vec<String>, String, String), String> {
    let primary_ff = exe_name("ffmpeg").to_ascii_lowercase();
    let primary_fp = exe_name("ffprobe").to_ascii_lowercase();

    let mut candidates = vec![(primary_ff.clone(), primary_fp.clone())];
    if !cfg!(windows) {
        candidates.push(("ffmpeg.exe".to_string(), "ffprobe.exe".to_string()));
    }

    for (ff_name, fp_name) in candidates {
        let mut ff_dirs: Vec<Vec<String>> = Vec::new();
        let mut fp_dirs: Vec<Vec<String>> = Vec::new();

        for parts in entries {
            if parts.is_empty() {
                continue;
            }
            let lower_parts: Vec<String> = parts.iter().map(|s| s.to_ascii_lowercase()).collect();
            let file = &lower_parts[lower_parts.len() - 1];
            let dir = lower_parts[..lower_parts.len() - 1].to_vec();
            if *file == ff_name && !ff_dirs.contains(&dir) {
                ff_dirs.push(dir.clone());
            }
            if *file == fp_name && !fp_dirs.contains(&dir) {
                fp_dirs.push(dir);
            }
        }

        let common: Vec<Vec<String>> = ff_dirs
            .into_iter()
            .filter(|d| fp_dirs.contains(d))
            .collect();

        if !common.is_empty() {
            let chosen = common
                .iter()
                .find(|d| d.last().map(|s| s.as_str()) == Some("bin"))
                .cloned()
                .unwrap_or_else(|| common[0].clone());
            return Ok((chosen, ff_name, fp_name));
        }
    }

    Err("В архиве FFmpeg не найдена пара ffmpeg/ffprobe в одном каталоге bin/".to_string())
}

/// Extract `ffmpeg(.exe)`, `ffprobe(.exe)`, and every `*.dll` from the same `bin/` directory
/// inside a verified `.zip` archive into `dest_dir`. Unrelated entries are ignored.
pub fn extract_ffmpeg_from_zip(archive: &Path, dest_dir: &Path) -> Result<ExtractedFfmpegBins, String> {
    let file = fs::File::open(archive)
        .map_err(|e| format!("Не удалось открыть архив FFmpeg: {e}"))?;
    let mut zip = zip::ZipArchive::new(file)
        .map_err(|e| format!("Не удалось прочитать ZIP-архив FFmpeg: {e}"))?;

    let mut parsed_entries: Vec<Vec<String>> = Vec::with_capacity(zip.len());
    for i in 0..zip.len() {
        let entry = zip
            .by_index(i)
            .map_err(|e| format!("Ошибка чтения оглавления ZIP-архива: {e}"))?;
        if entry.is_dir() {
            continue;
        }
        let name = entry
            .name()
            .map_err(|e| format!("Некорректное имя файла в ZIP-архиве: {e}"))?;
        parsed_entries.push(safe_zip_components(&name)?);
    }

    let (bin_dir, ff_match_name, fp_match_name) = find_bin_dir_in_entries(&parsed_entries)?;

    fs::create_dir_all(dest_dir)
        .map_err(|e| format!("Не удалось создать каталог FFmpeg: {e}"))?;

    let mut found_ffmpeg = false;
    let mut found_ffprobe = false;
    let mut dll_count = 0usize;

    for i in 0..zip.len() {
        let mut entry = zip
            .by_index(i)
            .map_err(|e| format!("Ошибка чтения файла в ZIP-архиве: {e}"))?;
        if entry.is_dir() {
            continue;
        }
        let entry_name = entry
            .name()
            .map_err(|e| format!("Некорректное имя файла в ZIP-архиве: {e}"))?
            .into_owned();
        let parts = safe_zip_components(&entry_name)?;
        if parts.len() != bin_dir.len() + 1 {
            continue;
        }
        let parent_lower: Vec<String> = parts[..bin_dir.len()]
            .iter()
            .map(|s| s.to_ascii_lowercase())
            .collect();
        if parent_lower != bin_dir {
            continue;
        }

        let orig_name = &parts[bin_dir.len()];
        let lower_name = orig_name.to_ascii_lowercase();

        let target_name = if lower_name == ff_match_name {
            found_ffmpeg = true;
            exe_name("ffmpeg")
        } else if lower_name == fp_match_name {
            found_ffprobe = true;
            exe_name("ffprobe")
        } else if lower_name.ends_with(".dll") {
            dll_count += 1;
            orig_name.clone()
        } else {
            continue;
        };

        let out_path = dest_dir.join(&target_name);
        let mut out_file = fs::File::create(&out_path)
            .map_err(|e| format!("Не удалось создать файл {}: {e}", out_path.display()))?;
        std::io::copy(&mut entry, &mut out_file)
            .map_err(|e| format!("Не удалось распаковать {target_name}: {e}"))?;
        out_file
            .flush()
            .map_err(|e| format!("Не удалось завершить запись {target_name}: {e}"))?;
    }

    if !found_ffmpeg || !found_ffprobe {
        return Err("ffmpeg или ffprobe не удалось извлечь из ZIP-архива FFmpeg".to_string());
    }

    Ok(ExtractedFfmpegBins { dll_count })
}

#[cfg(test)]
mod tests {
    use super::*;
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    fn write_test_zip(path: &Path, files: &[(&str, &[u8])]) {
        let file = fs::File::create(path).unwrap();
        let mut writer = ZipWriter::new(file);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, data) in files {
            writer.start_file(*name, opts).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap();
    }

    #[test]
    fn parses_ffmpeg_filters_and_encoders() {
        let filters = "Filters:\n  T.. deband            V->V       Debands video.\n  ..C tonemap           V->V       Conversion to/from different dynamic ranges.\n  ..C zscale            V->V       Apply resizing, colorspace and bit depth conversion.\n";
        assert!(filter_available(filters, "zscale"));
        assert!(filter_available(filters, "tonemap"));
        assert!(filter_available(filters, "deband"));
        assert!(!filter_available(filters, "libplacebo"));

        let encoders = "Encoders:\n V....D libx264              libx264 H.264 / AVC\n V....D h264_nvenc           NVIDIA NVENC H.264 encoder\n V....D hevc_nvenc           NVIDIA NVENC hevc encoder\n V....D libwebp_anim         libwebp WebP image\n";
        assert!(encoder_listed(encoders, "libx264"));
        assert!(encoder_listed(encoders, "h264_nvenc"));
        assert!(encoder_listed(encoders, "hevc_nvenc"));
        assert!(!encoder_listed(encoders, "h264_qsv"));
    }

    #[test]
    fn pinned_ffmpeg_release_constants_are_valid() {
        assert!(PINNED_FFMPEG_URL.starts_with("https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/"));
        assert!(PINNED_FFMPEG_URL.ends_with("win64-gpl-shared.zip"));
        let digest = validate_sha256_hex(PINNED_FFMPEG_SHA256).unwrap();
        assert_eq!(digest, "2765d16f165c9701ac8220704cee2f75b65358a100b246bd6263c36bb273f79f");
    }

    #[test]
    fn verifies_sha256_fail_closed() {
        let tmp = std::env::temp_dir().join(format!("seans-ff-sha-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let sample = tmp.join("archive.zip");
        fs::write(&sample, b"hello-ffmpeg-zip").unwrap();

        let digest = compute_sha256_file(&sample).unwrap();
        assert_eq!(digest.len(), 64);
        assert!(verify_sha256(&sample, &digest).is_ok());
        assert!(verify_sha256(&sample, &digest.to_ascii_uppercase()).is_ok());
        assert!(verify_sha256(&sample, &format!("  {digest}  ")).is_ok());
        assert!(verify_sha256(&sample, "").is_err());
        assert!(verify_sha256(&sample, "   ").is_err());
        assert!(verify_sha256(&sample, "0000").is_err());
        assert!(verify_sha256(&sample, &"z".repeat(64)).is_err());
        assert!(verify_sha256(&sample, &"0".repeat(64)).is_err());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn extracts_ffmpeg_ffprobe_and_dlls_from_shared_zip_and_ignores_unrelated_files() {
        let tmp = std::env::temp_dir().join(format!("seans-ff-zip-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let archive = tmp.join("ffmpeg-shared.zip");
        let dest = tmp.join("dest");
        let prefix = "ffmpeg-N-130566-g43ba638651-win64-gpl-shared";
        let ff_entry = format!("{prefix}/bin/ffmpeg.exe");
        let fp_entry = format!("{prefix}/bin/ffprobe.exe");
        let dll_entry = format!("{prefix}/bin/avcodec.dll");
        let dll2_entry = format!("{prefix}/bin/avformat-62.dll");
        let ffplay_entry = format!("{prefix}/bin/ffplay.exe");
        let readme_entry = format!("{prefix}/bin/README.txt");
        let lib_entry = format!("{prefix}/lib/avcodec.lib");
        let doc_entry = format!("{prefix}/doc/ffmpeg.html");
        let stray_dll_entry = format!("{prefix}/other/unrelated.dll");

        write_test_zip(
            &archive,
            &[
                (&ff_entry, b"MZ-ffmpeg-bin"),
                (&fp_entry, b"MZ-ffprobe-bin"),
                (&dll_entry, b"MZ-avcodec-dll"),
                (&dll2_entry, b"MZ-avformat-dll"),
                (&ffplay_entry, b"MZ-ffplay-unrelated"),
                (&readme_entry, b"unrelated-readme"),
                (&lib_entry, b"unrelated-lib"),
                (&doc_entry, b"unrelated-doc"),
                (&stray_dll_entry, b"unrelated-outside-bin"),
            ],
        );

        let sha = compute_sha256_file(&archive).unwrap();
        assert!(verify_sha256(&archive, &sha).is_ok());

        let extracted = extract_ffmpeg_from_zip(&archive, &dest).unwrap();
        assert_eq!(extracted.dll_count, 2);
        assert_eq!(fs::read(dest.join(exe_name("ffmpeg"))).unwrap(), b"MZ-ffmpeg-bin");
        assert_eq!(fs::read(dest.join(exe_name("ffprobe"))).unwrap(), b"MZ-ffprobe-bin");
        assert_eq!(fs::read(dest.join("avcodec.dll")).unwrap(), b"MZ-avcodec-dll");
        assert_eq!(fs::read(dest.join("avformat-62.dll")).unwrap(), b"MZ-avformat-dll");
        assert!(!dest.join("ffplay.exe").exists());
        assert!(!dest.join("README.txt").exists());
        assert!(!dest.join("avcodec.lib").exists());
        assert!(!dest.join("ffmpeg.html").exists());
        assert!(!dest.join("unrelated.dll").exists());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn rejects_zip_path_traversal_and_missing_ffprobe() {
        let tmp = std::env::temp_dir().join(format!("seans-ff-zip-err-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let evil_zip = tmp.join("evil.zip");
        write_test_zip(
            &evil_zip,
            &[
                ("pkg/bin/ffmpeg.exe", b"ff"),
                ("pkg/bin/ffprobe.exe", b"fp"),
                ("../escape.dll", b"evil"),
            ],
        );
        assert!(extract_ffmpeg_from_zip(&evil_zip, &tmp.join("dest_evil")).is_err());

        let missing_fp_zip = tmp.join("missing-fp.zip");
        write_test_zip(
            &missing_fp_zip,
            &[
                ("pkg/bin/ffmpeg.exe", b"ff"),
                ("pkg/bin/avcodec.dll", b"dll"),
            ],
        );
        assert!(extract_ffmpeg_from_zip(&missing_fp_zip, &tmp.join("dest_missing")).is_err());

        let _ = fs::remove_dir_all(&tmp);
    }
}
