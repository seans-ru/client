//! Runtime fetch of `libmpv-2.dll` into the per-user data dir.
//!
//! The DLLs are no longer bundled in the installer (115 MB would ride along
//! every update). Instead the first playback downloads the pinned shinchiro
//! archive, verifies its SHA-256 and extracts the DLLs into
//! `%LOCALAPPDATA%\ru.tedeshi.seans\mpv\`. Subsequent runs find them locally.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::Serialize;
use tauri::{AppHandle, Emitter};

/// Pinned winbuild archive — keep in sync with `scripts/fetch-mpv.ps1`.
const RELEASE_URL: &str = "https://github.com/shinchiro/mpv-winbuild-cmake/releases/download/20261210/mpv-dev-x86_64-20261210-git-afd386480c.7z";
const EXPECTED_SHA256: &str = "9f7cb0c52e4e1297aa5ab2e33fe59273b81646a8d93b9361042d8d4c875d3af5";

/// Tauri event carrying `DownloadProgress` while the archive streams in.
pub const DOWNLOAD_EVENT: &str = "player://libmpv-download";

/// Serialises concurrent `ensure()` calls so two opens never double-download.
static FETCH_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Serialize)]
pub struct DownloadProgress {
    pub downloaded: u64,
    pub total: Option<u64>,
}

/// `%LOCALAPPDATA%\ru.tedeshi.seans\mpv` — the writable DLL home.
pub fn local_mpv_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .map(|base| base.join("ru.tedeshi.seans").join("mpv"))
}

pub fn is_present(dir: &Path) -> bool {
    dir.join("libmpv-2.dll").is_file()
}

/// Guarantee `libmpv-2.dll` exists locally (checking `%LOCALAPPDATA%`, next to
/// the executable, `resources/mpv`, and dev `target/{debug,release}/mpv`
/// first), downloading it into `%LOCALAPPDATA%` only if missing everywhere.
pub fn ensure(app: &AppHandle) -> Result<PathBuf, String> {
    // Fast path: libmpv-2.dll is already present locally (bundled / dev / prior run).
    if let Some(existing) = super::ffi::locate_mpv_dir() {
        return Ok(existing);
    }

    let dir = local_mpv_dir().ok_or_else(|| "Не удалось определить LOCALAPPDATA".to_string())?;
    if is_present(&dir) {
        return Ok(dir);
    }

    let _guard = FETCH_LOCK
        .lock()
        .map_err(|_| "Сбой внутренней блокировки загрузки".to_string())?;
    // Re-check after acquiring the lock: another caller may have finished.
    if let Some(existing) = super::ffi::locate_mpv_dir() {
        return Ok(existing);
    }
    if is_present(&dir) {
        return Ok(dir);
    }

    let _ = app.emit(
        DOWNLOAD_EVENT,
        DownloadProgress { downloaded: 0, total: None },
    );

    let work = std::env::temp_dir().join(format!("seans-mpv-{}", std::process::id()));
    let result = download_and_extract(app, &dir, &work);
    let _ = fs::remove_dir_all(&work);
    result.map(|_| dir)
}

fn download_and_extract(app: &AppHandle, dest_dir: &Path, work: &Path) -> Result<(), String> {
    fs::create_dir_all(work).map_err(|e| format!("Не удалось создать temp-каталог: {e}"))?;
    let archive = work.join("mpv-dev.7z");

    download_to_file(app, &archive)?;
    verify_sha256(&archive)?;
    extract_dlls(&archive, dest_dir)
}

fn download_to_file(app: &AppHandle, path: &Path) -> Result<(), String> {
    let agent = ureq::builder()
        .timeout_connect(std::time::Duration::from_secs(20))
        .timeout_read(std::time::Duration::from_secs(90))
        .build();
    let response = agent
        .get(RELEASE_URL)
        .call()
        .map_err(|e| format!("Не удалось скачать libmpv: {e}"))?;

    let total = response
        .header("Content-Length")
        .and_then(|v| v.parse::<u64>().ok());

    let mut reader = response.into_reader();
    let mut file =
        fs::File::create(path).map_err(|e| format!("Не удалось создать файл загрузки: {e}"))?;

    let mut buf = vec![0u8; 64 * 1024];
    let mut downloaded: u64 = 0;
    let mut last_emit = std::time::Instant::now() - std::time::Duration::from_secs(1);

    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("Ошибка чтения загрузки: {e}"))?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])
            .map_err(|e| format!("Ошибка записи загрузки: {e}"))?;
        downloaded += n as u64;

        if last_emit.elapsed() >= std::time::Duration::from_millis(250) {
            let _ = app.emit(
                DOWNLOAD_EVENT,
                DownloadProgress { downloaded, total },
            );
            last_emit = std::time::Instant::now();
        }
    }

    let _ = app.emit(
        DOWNLOAD_EVENT,
        DownloadProgress { downloaded, total },
    );
    Ok(())
}

fn verify_sha256(path: &Path) -> Result<(), String> {
    use sha2::{Digest, Sha256};

    let mut file =
        fs::File::open(path).map_err(|e| format!("Не удалось открыть архив: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("Ошибка чтения архива: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = format!("{:x}", hasher.finalize());

    if digest != EXPECTED_SHA256 {
        return Err(format!(
            "SHA256 архива libmpv не совпал (ожидалось {EXPECTED_SHA256}, получено {digest})"
        ));
    }
    Ok(())
}

/// Extract every `*.dll` from the archive into `dest_dir`, normalising the
/// import name (`mpv-2.dll` → `libmpv-2.dll`) the same way fetch-mpv.ps1 does.
fn extract_dlls(archive: &Path, dest_dir: &Path) -> Result<(), String> {
    let extract_dir = archive
        .parent()
        .ok_or("Внутренняя ошибка: архив без родительского каталога")?
        .join("extract");
    fs::create_dir_all(&extract_dir)
        .map_err(|e| format!("Не удалось создать каталог распаковки: {e}"))?;

    sevenz_rust::decompress_file(archive, &extract_dir)
        .map_err(|e| format!("Не удалось распаковать архив libmpv: {e}"))?;

    let mut dlls = Vec::new();
    collect_dlls(&extract_dir, &mut dlls)?;
    if dlls.is_empty() {
        return Err("В архиве libmpv не найдено DLL".to_string());
    }

    fs::create_dir_all(dest_dir)
        .map_err(|e| format!("Не удалось создать каталог libmpv: {e}"))?;

    for src in &dlls {
        let mut name = src
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();
        if matches!(name.as_str(), "mpv-2.dll" | "mpv.dll" | "libmpv.dll") {
            name = "libmpv-2.dll".to_string();
        }
        fs::copy(src, dest_dir.join(&name))
            .map_err(|e| format!("Не удалось скопировать {name}: {e}"))?;
    }

    if !is_present(dest_dir) {
        return Err("libmpv-2.dll не найден после распаковки".to_string());
    }
    Ok(())
}

fn collect_dlls(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|e| format!("Ошибка чтения каталога: {e}"))? {
        let entry = entry.map_err(|e| format!("Ошибка чтения каталога: {e}"))?;
        let path = entry.path();
        if path.is_dir() {
            collect_dlls(&path, out)?;
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("dll"))
            .unwrap_or(false)
        {
            out.push(path);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_dir_lives_under_localappdata() {
        if let Some(dir) = local_mpv_dir() {
            assert!(dir.ends_with("ru.tedeshi.seans\\mpv") || dir.ends_with("ru.tedeshi.seans/mpv"));
        }
    }

    #[test]
    fn missing_dll_is_not_present() {
        let tmp = std::env::temp_dir().join("seans-mpv-test-missing");
        let _ = fs::remove_dir_all(&tmp);
        assert!(!is_present(&tmp));
        fs::create_dir_all(&tmp).unwrap();
        assert!(!is_present(&tmp));
        fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn locates_and_initializes_real_local_libmpv_when_present() {
        let Some(dir) = super::super::ffi::locate_mpv_dir() else {
            return;
        };
        assert!(is_present(&dir));
        let api = super::super::ffi::MpvApi::load_from_dir(&dir)
            .expect("local libmpv-2.dll must load and resolve all symbols");
        unsafe {
            let handle = api.create().expect("mpv_create");
            api.set_option_string(handle, "vo", "libmpv").unwrap();
            api.set_option_string(handle, "hwdec", "auto-safe").unwrap();
            api.set_option_string(handle, "keep-open", "yes").unwrap();
            api.set_option_string(handle, "network-timeout", "60").unwrap();
            api.set_option_string(handle, "demuxer-lavf-o", super::super::session::LAVF_DEMUXER_OPTS).unwrap();
            api.set_option_string(handle, "hls-bitrate", "no").unwrap();
            api.initialize(handle).expect("mpv_initialize with vo=libmpv must succeed");
            api.terminate_destroy(handle);
        }
    }
}
