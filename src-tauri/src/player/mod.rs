//! In-process libmpv player (M7 / frame-stream).
//!
//! - DLLs live in `%LOCALAPPDATA%\ru.tedeshi.seans\mpv\` and are fetched on
//!   first playback (`mpv_fetch.rs`) — the installer no longer carries them,
//!   so updates stay ~7 MB. `scripts/fetch-mpv.ps1` remains for dev builds.
//! - Rendering: `vo=libmpv` into an offscreen GL target (`gl.rs`), frames are
//!   streamed to the page canvas (`frames.rs`) so HTML chrome can overlay the
//!   video without Win32/WebView2 z-order conflicts.
//! - HW decode: `hwdec=auto-safe` (d3d11va / dxva2 / nvdec with soft fallback).
//! - Errors are surfaced to JS as Russian strings («Не удалось открыть файл»,
//!   missing DLL → rebuild hint). No infinite spinner.

pub mod commands;
pub mod ffi;
pub mod frames;
pub mod gl;
pub mod host;
pub mod mpv_fetch;
pub mod session;

use std::sync::{Arc, OnceLock};

pub use commands::*;

use ffi::MpvApi;

/// Cached `MpvApi` (LoadLibrary once per process).
fn api_cache() -> &'static OnceLock<Arc<MpvApi>> {
    static CACHE: OnceLock<OnceLock<Arc<MpvApi>>> = OnceLock::new();
    CACHE.get_or_init(OnceLock::new)
}

/// Load (or reuse) libmpv-2.dll, fetching it into LOCALAPPDATA on first use.
/// Pass an `AppHandle` so the first-use download can emit progress events
/// (`player://libmpv-download`).
pub fn load_api_with_app(app: Option<&tauri::AppHandle>) -> Result<Arc<MpvApi>, String> {
    if let Some(api) = api_cache().get() {
        return Ok(api.clone());
    }
    let dir = match ffi::locate_mpv_dir() {
        Some(dir) => dir,
        None => {
            let app = app.ok_or_else(|| {
                "Не найден libmpv-2.dll — пересоберите приложение с scripts/fetch-mpv.ps1"
                    .to_string()
            })?;
            mpv_fetch::ensure(app)?
        }
    };
    let api = MpvApi::load_from_dir(&dir)?;
    let _ = api_cache().set(api.clone());
    Ok(api)
}
