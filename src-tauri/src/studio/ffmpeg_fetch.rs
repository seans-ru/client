use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter};

/// Pinned BtbN/FFmpeg-Builds Windows x64 GPL archive.
/// Keep SHA-256 in sync when rotating the pinned build.
pub const PINNED_FFMPEG_URL: &str = "https://github.com/BtbN/FFmpeg-Builds/releases/download/autobuild-2026-06-30-13-07/ffmpeg-n7.1.1-8-g41b3ed3364-win64-gpl-7.1.1.7z";
pub const PINNED_FFMPEG_SHA256: &str = "";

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
        let candidate = PathBuf::from(raw);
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

/// Verify file SHA-256 against an expected lowercase hex digest.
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
    let expected_trimmed = expected.trim().to_ascii_lowercase();
    if expected_trimmed.is_empty() {
        return Err("Не задан SHA-256 хэш для проверки архива FFmpeg (авто-скачивание заблокировано до пиннинга контрольной суммы)".to_string());
    }
    let actual = compute_sha256_file(path)?;
    if actual != expected_trimmed {
        return Err(format!(
            "SHA-256 архива FFmpeg не совпал (ожидалось {expected_trimmed}, получено {actual})"
        ));
    }
    Ok(())
}

/// Ensure `ffmpeg` and `ffprobe` exist locally; if missing, download the pinned BtbN `.7z`,
/// verify SHA-256, extract only `ffmpeg(.exe)` and `ffprobe(.exe)` to `%LOCALAPPDATA%\ru.tedeshi.seans\ffmpeg\`,
/// and remove temporary files.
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
    fs::create_dir_all(work).map_err(|e| format!("Не удалось создать temp-каталог FFmpeg: {e}"))?;
    let archive = work.join("ffmpeg-win64-gpl.7z");

    download_archive(app, &archive, PINNED_FFMPEG_URL)?;
    verify_sha256(&archive, PINNED_FFMPEG_SHA256)?;
    extract_only_ffmpeg_bins(&archive, dest_dir)?;

    let ff = dest_dir.join(exe_name("ffmpeg"));
    let fp = dest_dir.join(exe_name("ffprobe"));
    if !ff.is_file() || !fp.is_file() {
        return Err("ffmpeg/ffprobe не найдены после распаковки архива".to_string());
    }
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

fn extract_only_ffmpeg_bins(archive: &Path, dest_dir: &Path) -> Result<(), String> {
    let extract_dir = archive
        .parent()
        .ok_or("Внутренняя ошибка: архив без родительского каталога")?
        .join("extract");
    fs::create_dir_all(&extract_dir)
        .map_err(|e| format!("Не удалось создать каталог распаковки: {e}"))?;

    sevenz_rust::decompress_file(archive, &extract_dir)
        .map_err(|e| format!("Не удалось распаковать архив FFmpeg: {e}"))?;

    copy_ffmpeg_binaries_from_tree(&extract_dir, dest_dir)
}

/// Walk extracted BtbN archive tree and copy only `ffmpeg(.exe)` and `ffprobe(.exe)` into `dest_dir`.
pub fn copy_ffmpeg_binaries_from_tree(search_dir: &Path, dest_dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dest_dir)
        .map_err(|e| format!("Не удалось создать каталог FFmpeg: {e}"))?;

    let mut found_ffmpeg: Option<PathBuf> = None;
    let mut found_ffprobe: Option<PathBuf> = None;
    let ff_target = exe_name("ffmpeg").to_ascii_lowercase();
    let fp_target = exe_name("ffprobe").to_ascii_lowercase();

    find_named_files(search_dir, &ff_target, &fp_target, &mut found_ffmpeg, &mut found_ffprobe)?;

    let ff_src = found_ffmpeg.ok_or_else(|| "ffmpeg не найден в распакованном архиве".to_string())?;
    let fp_src =
        found_ffprobe.ok_or_else(|| "ffprobe не найден в распакованном архиве".to_string())?;

    fs::copy(&ff_src, dest_dir.join(exe_name("ffmpeg")))
        .map_err(|e| format!("Не удалось скопировать ffmpeg: {e}"))?;
    fs::copy(&fp_src, dest_dir.join(exe_name("ffprobe")))
        .map_err(|e| format!("Не удалось скопировать ffprobe: {e}"))?;

    Ok(())
}

fn find_named_files(
    dir: &Path,
    ff_name: &str,
    fp_name: &str,
    ff_out: &mut Option<PathBuf>,
    fp_out: &mut Option<PathBuf>,
) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|e| format!("Ошибка чтения каталога: {e}"))? {
        let entry = entry.map_err(|e| format!("Ошибка чтения каталога: {e}"))?;
        let path = entry.path();
        if path.is_dir() {
            find_named_files(&path, ff_name, fp_name, ff_out, fp_out)?;
        } else if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            let lower = name.to_ascii_lowercase();
            if lower == ff_name && ff_out.is_none() {
                *ff_out = Some(path);
            } else if lower == fp_name && fp_out.is_none() {
                *fp_out = Some(path);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn verifies_sha256_and_copies_only_target_binaries() {
        let tmp = std::env::temp_dir().join(format!("seans-ff-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let src_tree = tmp.join("pkg").join("bin");
        let dest = tmp.join("dest");
        fs::create_dir_all(&src_tree).unwrap();

        let ff_file = src_tree.join(exe_name("ffmpeg"));
        let fp_file = src_tree.join(exe_name("ffprobe"));
        let extra_dll = src_tree.join("avcodec.dll");
        fs::write(&ff_file, b"hello-ffmpeg").unwrap();
        fs::write(&fp_file, b"hello-ffprobe").unwrap();
        fs::write(&extra_dll, b"ignore-me").unwrap();

        let digest = compute_sha256_file(&ff_file).unwrap();
        assert!(verify_sha256(&ff_file, &digest).is_ok());
        assert!(verify_sha256(&ff_file, "").is_err());
        assert!(verify_sha256(&ff_file, "0000").is_err());

        copy_ffmpeg_binaries_from_tree(&tmp.join("pkg"), &dest).unwrap();
        assert!(dest.join(exe_name("ffmpeg")).is_file());
        assert!(dest.join(exe_name("ffprobe")).is_file());
        assert!(!dest.join("avcodec.dll").exists());

        let _ = fs::remove_dir_all(&tmp);
    }
}
