//! libmpv session lifecycle (M7): open URL, transport, tracks, events.
//!
//! One global session at a time (the UI has a single player surface). The mpv
//! event loop runs on a dedicated thread and pushes JSON state to the frontend
//! via Tauri events (`player://state`).
//!
//! Locking rules (avoid deadlocks):
//! - `SESSION` mutex guards only the session record; it is **never** held while
//!   joining the event thread.
//! - The event loop shares `Arc<Mutex<PlayerSnapshot>>` and does not touch
//!   `SESSION`.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use super::ffi::{
    self, MpvApi, MpvHandle, MpvNodeList, MPV_END_FILE_REASON_EOF, MPV_END_FILE_REASON_ERROR,
    MPV_EVENT_END_FILE, MPV_EVENT_FILE_LOADED, MPV_EVENT_IDLE, MPV_EVENT_LOG_MESSAGE,
    MPV_EVENT_PAUSE, MPV_EVENT_PLAYBACK_RESTART, MPV_EVENT_PROPERTY_CHANGE, MPV_EVENT_SHUTDOWN,
    MPV_EVENT_TRACKS_CHANGED, MPV_EVENT_UNPAUSE, MPV_FORMAT_FLAG, MPV_FORMAT_NODE_ARRAY,
    MPV_FORMAT_NODE_MAP, MPV_FORMAT_STRING, MPV_RENDER_UPDATE_FRAME, OPEN_FAILED_ERROR,
};
use super::frames;
use super::gl;
use super::host::{self, HostWindow};

/// Tauri event name carrying a full `PlayerSnapshot`.
pub const PLAYER_STATE_EVENT: &str = "player://state";
/// Tauri event name emitted when libmpv detects HTTP 401/403 on a stream/S3 URL.
pub const PLAYER_URL_EXPIRED_EVENT: &str = "player://url-expired";

/// Render caps and bounds.
const MIN_FRAME_INTERVAL_60: Duration = Duration::from_nanos(16_666_667);
const MIN_FRAME_INTERVAL_30: Duration = Duration::from_nanos(33_333_333);
const MIN_FRAME_INTERVAL_15: Duration = Duration::from_nanos(66_666_667);
const RENDER_MAX_WIDTH: i32 = 1920;
const RENDER_MAX_HEIGHT: i32 = 1080;
/// Cooldown between consecutive `player://url-expired` emissions.
const URL_EXPIRED_COOLDOWN: Duration = Duration::from_secs(3);
/// Window in which a logged HTTP 401/403 explains a subsequent `END_FILE` error.
const HTTP_ERROR_FRESH_WINDOW: Duration = Duration::from_secs(5);

/// Default lavf options (adds `seg_max_retry=3` for HLS resilience).
/// Note: `timeout` was removed because newer libmpv/FFmpeg builds reject it as an AVOption;
/// socket timeouts are controlled by mpv's `network-timeout`.
pub(crate) const LAVF_DEMUXER_OPTS: &str =
    "reconnect=1,reconnect_streamed=1,reconnect_delay_max=5,seg_max_retry=3";

/// HLS and external track options passed from `player_open`.
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OpenPlayerHlsOptions {
    pub hls_bitrate: Option<String>,
    pub external_sub_urls: Vec<String>,
    pub prefer_subs_off: Option<bool>,
}

/// Payload for `player://url-expired`.
#[derive(Debug, Clone, Serialize)]
pub struct PlayerUrlExpiredPayload {
    pub position: f64,
    pub reason: String,
}

/* ---------------------------------------------------------------- snapshot */

#[derive(Debug, Clone, Serialize)]
pub struct TrackInfo {
    pub id: i64,
    /// "audio" | "video" | "sub"
    pub kind: String,
    pub title: String,
    pub lang: String,
    pub codec: String,
    pub selected: bool,
    pub external: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlayerSnapshot {
    pub position: f64,
    pub duration: f64,
    pub pause: bool,
    pub eof: bool,
    pub error: Option<String>,
    pub tracks: Vec<TrackInfo>,
    /// Active hwdec name ("no" when software). Surfaced read-only in Settings.
    pub hwdec: String,
    /// Active video output (`vo-current`) — diagnostic for embed issues.
    pub vo: String,
    /// Decoded frame size (`video-params` w/h), 0 when no video.
    pub video_w: i64,
    pub video_h: i64,
    pub speed: f64,
    pub volume: f64,
    pub mute: bool,
    pub fullscreen: bool,
    pub idle: bool,
    pub file_loaded: bool,
    pub url: String,
    /// Active HLS `hls-bitrate` setting (`"no"` for ABR, `"max"`, `"min"`, or bps).
    pub hls_bitrate: String,
    /// Demuxer cache duration in seconds (`demuxer-cache-duration`).
    pub demuxer_cache_duration: f64,
    /// Most recent HTTP 401/403 status observed from mpv/ffmpeg log messages.
    pub last_http_status: Option<u16>,
    /// True when a stream/S3 URL expired and requires token refresh + reload.
    pub url_expired: bool,
}

impl Default for PlayerSnapshot {
    fn default() -> Self {
        PlayerSnapshot {
            position: 0.0,
            duration: 0.0,
            pause: true,
            eof: false,
            error: None,
            tracks: Vec::new(),
            hwdec: "no".to_string(),
            vo: String::new(),
            video_w: 0,
            video_h: 0,
            speed: 1.0,
            volume: 100.0,
            mute: false,
            fullscreen: false,
            idle: true,
            file_loaded: false,
            url: String::new(),
            hls_bitrate: "max".to_string(),
            demuxer_cache_duration: 0.0,
            last_http_status: None,
            url_expired: false,
        }
    }
}

/// Track & transport state restored after an in-place HLS quality reload (`loadfile replace`).
#[derive(Debug, Clone)]
struct PendingTrackRestore {
    aid: Option<String>,
    sid: Option<String>,
    pause: Option<bool>,
}

/* ----------------------------------------------------------------- session */

type SharedSnapshot = Arc<Mutex<PlayerSnapshot>>;

/// `*mut MpvHandle` wrapper that is `Send` for the event thread.
/// The pointer is only used by the mpv API (documented as callable from any
/// thread for `mpv_wait_event` / property access).
#[derive(Clone, Copy)]
struct SendHandle(*mut MpvHandle);
unsafe impl Send for SendHandle {}
unsafe impl Sync for SendHandle {}

struct SessionInner {
    api: Arc<MpvApi>,
    handle: *mut MpvHandle,
    host: HostWindow,
    app: AppHandle,
    stop: Arc<AtomicBool>,
    snapshot: SharedSnapshot,
    pending_restore: Arc<Mutex<Option<PendingTrackRestore>>>,
    event_thread: Option<JoinHandle<()>>,
    /// Offscreen render loop (`vo=libmpv` → GL FBO → frame stream).
    render_stop: Arc<AtomicBool>,
    render_thread: Option<JoinHandle<()>>,
    render_size: Arc<RenderSize>,
}

/// Desired frame size in physical pixels (JS `player_sync_size` → render target).
struct RenderSize {
    width: AtomicI32,
    height: AtomicI32,
}

impl RenderSize {
    fn new(width: i32, height: i32) -> Arc<RenderSize> {
        Arc::new(RenderSize {
            width: AtomicI32::new(width.max(2)),
            height: AtomicI32::new(height.max(2)),
        })
    }

    fn set(&self, width: i32, height: i32) {
        self.width.store(width.max(2), Ordering::SeqCst);
        self.height.store(height.max(2), Ordering::SeqCst);
    }

    fn get(&self) -> (i32, i32) {
        (
            self.width.load(Ordering::SeqCst),
            self.height.load(Ordering::SeqCst),
        )
    }
}

/// Wake-up signal for the render loop (mpv `update_callback` → render now).
struct RenderSignal {
    flag: Mutex<bool>,
    cv: Condvar,
}

impl RenderSignal {
    fn notify(&self) {
        if let Ok(mut flag) = self.flag.lock() {
            *flag = true;
        }
        self.cv.notify_all();
    }

    /// Wait until notified or `stop` is set, coalescing bursts that arrive
    /// before `throttle_until`. Returns `true` if a notification arrived.
    fn wait_throttled(
        &self,
        stop: &AtomicBool,
        throttle_until: Instant,
        max_wait: Duration,
    ) -> bool {
        let mut flag = self.flag.lock().unwrap_or_else(|e| e.into_inner());
        while !*flag && !stop.load(Ordering::SeqCst) {
            let remaining = throttle_until.saturating_duration_since(Instant::now());
            let wait = if remaining > Duration::ZERO && remaining < max_wait {
                remaining
            } else {
                max_wait
            };
            let (guard, _) = self
                .cv
                .wait_timeout(flag, wait)
                .unwrap_or_else(|e| e.into_inner());
            flag = guard;
            if !*flag {
                let _ = remaining;
                if Instant::now() >= throttle_until {
                    return false;
                }
            }
        }
        if *flag && !stop.load(Ordering::SeqCst) {
            let remaining = throttle_until.saturating_duration_since(Instant::now());
            if remaining > Duration::ZERO {
                let (guard, _) = self
                    .cv
                    .wait_timeout(flag, remaining)
                    .unwrap_or_else(|e| e.into_inner());
                flag = guard;
            }
            *flag = false;
            true
        } else {
            *flag = false;
            false
        }
    }
}

unsafe extern "C" fn on_render_update(user: *mut c_void) {
    if user.is_null() {
        return;
    }
    let signal = &*(user as *const RenderSignal);
    signal.notify();
}

/// Owns the GL surface + mpv render context on its thread. Draws each updated
/// video frame into the offscreen texture-backed FBO, reads pixels back via
/// the async 2-slot PBO ring (with reusable pooled buffers), and publishes
/// zero-copy `Arc<FramePacket>` frames to the frame stream hub.
fn render_loop(
    api: Arc<MpvApi>,
    handle: SendHandle,
    hwnd: isize,
    app: AppHandle,
    size: Arc<RenderSize>,
    hub: Arc<frames::FrameHub>,
    stop: Arc<AtomicBool>,
) {
    let (w, h) = size.get();
    let mut gl = match gl::GlSurface::attach(hwnd, w, h) {
        Ok(surface) => surface,
        Err(e) => {
            eprintln!("[player] GL attach failed: {e}");
            return;
        }
    };
    let handle = handle.0;

    let (get_proc_address, get_proc_address_ctx) = gl.proc_address_fn();
    let init = ffi::MpvOpenGLInitParams {
        get_proc_address: Some(get_proc_address),
        get_proc_address_ctx,
    };
    let rctx = match unsafe { api.render_context_create(handle, &init) } {
        Ok(ctx) => ctx,
        Err(e) => {
            eprintln!("[player] render context failed: {e}");
            return;
        }
    };

    let signal = Box::into_raw(Box::new(RenderSignal {
        flag: Mutex::new(false),
        cv: Condvar::new(),
    }));
    unsafe {
        api.render_context_set_update_callback(
            rctx,
            Some(on_render_update),
            signal as *mut c_void,
        );
    }
    println!("[player] render pipeline ready ({}x{})", w, h);

    let mut rendered: u64 = 0;
    let mut render_errors: u32 = 0;
    let mut last_frame_at = Instant::now() - MIN_FRAME_INTERVAL_60;
    let mut pending_frame_pts = 0.0f64;

    while !stop.load(Ordering::SeqCst) {
        let minimized = app
            .get_webview_window("main")
            .and_then(|win| win.is_minimized().ok())
            .unwrap_or(false);
        let (cur_w, cur_h) = gl.size();
        let min_interval = if minimized {
            if cur_w * cur_h <= 640 * 360 {
                MIN_FRAME_INTERVAL_30
            } else {
                MIN_FRAME_INTERVAL_15
            }
        } else {
            MIN_FRAME_INTERVAL_60
        };

        let throttle_until = last_frame_at + min_interval;
        let max_wait = if gl.has_pending_pbo() {
            Duration::from_millis(4)
        } else {
            Duration::from_millis(100)
        };
        let notified = unsafe { (*signal).wait_throttled(&stop, throttle_until, max_wait) };
        if stop.load(Ordering::SeqCst) {
            break;
        }

        let (target_w, target_h) = size.get();
        let resized = (target_w, target_h) != gl.size();
        if resized {
            if let Err(e) = gl.resize(target_w, target_h) {
                eprintln!("[player] GL resize: {e}");
            }
        }
        let (fw, fh) = gl.size();

        // If we didn't resize and were only draining a pending PBO frame,
        // publish it without invoking mpv_render_context_render.
        if !resized && !notified {
            if gl.has_pending_pbo() {
                let len = (fw as usize) * (fh as usize) * 4;
                let mut buf = hub.acquire_buffer(len);
                if gl.poll_pending_pbo_into(&mut buf) {
                    hub.publish(Arc::new(frames::FramePacket {
                        width: fw as u32,
                        height: fh as u32,
                        pts: pending_frame_pts,
                        pixels: Arc::new(buf),
                    }));
                    rendered += 1;
                }
            }
            continue;
        }

        let fbo = ffi::MpvOpenGLFbo {
            fbo: gl.fbo_id(),
            w: fw,
            h: fh,
            internal_format: gl.internal_format(),
        };
        let flags = unsafe { api.render_context_update(rctx) };
        if !resized && (flags & MPV_RENDER_UPDATE_FRAME) == 0 {
            continue;
        }

        match unsafe { api.render_context_render(rctx, &fbo, false) } {
            Ok(()) => {
                last_frame_at = Instant::now();
                let pts = unsafe { api.get_property_f64(handle, "time-pos") }.unwrap_or(0.0);
                let len = (fw as usize) * (fh as usize) * 4;
                let mut buf = hub.acquire_buffer(len);
                if gl.read_pixels_pbo_into(&mut buf) {
                    if rendered == 1 || (rendered + 1) % 120 == 0 {
                        let mid = (((fh / 2) as usize) * (fw as usize)
                            + (fw / 2) as usize)
                            * 4;
                        let px = buf.get(mid..mid + 4).unwrap_or(&[0, 0, 0, 0]);
                        println!(
                            "[player] frames={} size={}x{} pts={:.2} mid_px=RGBA{}/{}/{}/{}",
                            rendered + 1, fw, fh, pts, px[0], px[1], px[2], px[3]
                        );
                    }
                    hub.publish(Arc::new(frames::FramePacket {
                        width: fw as u32,
                        height: fh as u32,
                        pts,
                        pixels: Arc::new(buf),
                    }));
                    rendered += 1;
                    pending_frame_pts = pts;
                } else {
                    // Hold onto the timestamp of the in-flight PBO slot.
                    pending_frame_pts = pts;
                }
            }
            Err(e) => {
                render_errors += 1;
                if render_errors <= 3 {
                    eprintln!("[player] render error: {e}");
                }
            }
        }
    }
    println!("[player] render loop exit (frames={rendered})");

    unsafe {
        api.render_context_set_update_callback(rctx, None, std::ptr::null_mut());
        api.render_context_free(rctx);
        drop(Box::from_raw(signal));
    }
}

// `MpvHandle` is only used under the session mutex / event thread protocol.
unsafe impl Send for SessionInner {}

struct Session {
    inner: Mutex<Option<SessionInner>>,
}

fn session() -> &'static Session {
    static SESSION: OnceLock<Session> = OnceLock::new();
    SESSION.get_or_init(|| Session {
        inner: Mutex::new(None),
    })
}

fn emit_state(app: &AppHandle, snap: &PlayerSnapshot) {
    let _ = app.emit(PLAYER_STATE_EVENT, snap.clone());
}

/// Clamp playback speed to the product range 0.25–2.0.
pub fn clamp_speed(speed: f64) -> f64 {
    if !speed.is_finite() {
        return 1.0;
    }
    speed.clamp(0.25, 2.0)
}

/// Clamp an absolute seek into [0, duration] (duration 0 → no upper bound).
pub fn clamp_seek(seconds: f64, duration: f64) -> f64 {
    if !seconds.is_finite() {
        return 0.0;
    }
    let lo = 0.0;
    let hi = if duration.is_finite() && duration > 0.0 {
        duration
    } else {
        f64::MAX
    };
    seconds.max(lo).min(hi)
}

/// Uniformly clamp render dimensions into `(max_w, max_h)` while preserving
/// the requested aspect ratio and rounding to even dimensions `>= 2`.
/// Keeps mpv `osd-dimensions` and `PipWindow` layout strictly consistent.
pub fn clamp_render_dimensions(width: i32, height: i32, max_w: i32, max_h: i32) -> (i32, i32) {
    let w = width.max(2);
    let h = height.max(2);
    let limit_w = (max_w.max(2) & !1).max(2);
    let limit_h = (max_h.max(2) & !1).max(2);

    let scale = (limit_w as f64 / w as f64)
        .min(limit_h as f64 / h as f64)
        .min(1.0);
    let out_w = (((w as f64) * scale).round() as i32).clamp(2, limit_w) & !1;
    let out_h = (((h as f64) * scale).round() as i32).clamp(2, limit_h) & !1;
    (out_w.max(2), out_h.max(2))
}

/// Validate an `hls-bitrate` setting: `"no"`, `"min"`, `"max"`, or a positive
/// integer bps string. Rejects empty, zero, negative, floats, and injection junk.
pub fn validate_hls_bitrate(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("hls-bitrate is empty".to_string());
    }
    let lower = trimmed.to_ascii_lowercase();
    if matches!(lower.as_str(), "no" | "min" | "max") {
        return Ok(lower);
    }
    if !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("invalid hls-bitrate: {raw}"));
    }
    match trimmed.parse::<u64>() {
        Ok(bps) if bps > 0 => Ok(bps.to_string()),
        _ => Err(format!("hls-bitrate must be > 0: {raw}")),
    }
}

/// Sanitize an HTTP header field for mpv `http-header-fields`: strips/rejects
/// CR/LF injection characters.
pub fn sanitize_http_header_field(field: &str) -> Option<String> {
    let trimmed = field.trim();
    if trimmed.is_empty() || trimmed.contains('\r') || trimmed.contains('\n') {
        return None;
    }
    Some(trimmed.to_string())
}

fn contains_status_token(text: &str, code: u16) -> bool {
    let needle = code.to_string();
    let bytes = text.as_bytes();
    let mut start = 0;
    while let Some(rel) = text[start..].find(&needle) {
        let idx = start + rel;
        let end = idx + needle.len();
        let before_ok = idx == 0 || !bytes[idx - 1].is_ascii_digit();
        let after_ok = end >= bytes.len() || !bytes[end].is_ascii_digit();
        if before_ok && after_ok {
            return true;
        }
        start = end;
    }
    false
}

/// Detect HTTP 401/403 auth/expiry failures from mpv/ffmpeg/hls log messages.
pub fn detect_http_auth_error(prefix: &str, text: &str) -> Option<u16> {
    let p = prefix.trim().to_ascii_lowercase();
    let relevant_prefix = matches!(
        p.as_str(),
        "ffmpeg" | "lavf" | "hls" | "http" | "curl" | "demux" | "demuxer" | "stream"
    );
    if !relevant_prefix {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    if contains_status_token(&lower, 403)
        || lower.contains("forbidden")
        || lower.contains("access denied")
    {
        return Some(403);
    }
    if contains_status_token(&lower, 401) || lower.contains("unauthorized") {
        return Some(401);
    }
    None
}

/// Property value accepted by the extension bridge (`player_set_property`).
/// Untagged serde: JSON string | number | boolean (spec: player-extensibility
/// §S2.5).
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(untagged)]
pub enum PropertyValue {
    Str(String),
    Num(f64),
    Flag(bool),
}

/// Reserved property names the extension bridge must never write - they
/// control the embedded render surface and breaking them kills playback.
pub fn guard_property_name(name: &str) -> Result<(), String> {
    match name {
        "" => Err("property name is empty".to_string()),
        "wid" | "vo" | "gpu-context" | "init-options" => {
            Err("property is reserved".to_string())
        }
        _ => Ok(()),
    }
}

/// mpv command flags that may precede the command name in argv — the full
/// `cmd_flags[]` set from input/cmd.c (matched after `_` -> `-` normalization;
/// mpv itself matches flags case-sensitively without normalization).
const COMMAND_FLAGS: &[&str] = &[
    "no-osd",
    "osd-bar",
    "osd-msg",
    "osd-msg-bar",
    "osd-auto",
    "raw",
    "expand-properties",
    "async",
    "sync",
    "repeatable",
    "nonrepeatable",
    "nonscalable",
];

/// Property-writing mpv commands pass the property name as the word after the
/// command name - those names must respect the same reserved-name guard
/// (`bridge_command` path). Leading command flags are skipped and `_` acts as
/// `-` in command names (`cycle_values` == `cycle-values`), matching mpv's
/// argv parser (input/cmd.c `find_cmd`).
pub fn guard_command_args(args: &[String]) -> Result<(), String> {
    if args.is_empty() {
        return Err("command args are empty".to_string());
    }
    let normalize = |s: &str| s.replace('_', "-");
    let mut idx = 0;
    while idx < args.len() && COMMAND_FLAGS.contains(&normalize(&args[idx]).as_str()) {
        idx += 1;
    }
    let Some(name) = args.get(idx) else {
        return Ok(());
    };
    match normalize(name).as_str() {
        "set" | "add" | "cycle" | "cycle-values" | "multiply" | "change-list" => {
            match args.get(idx + 1) {
                Some(prop) => guard_property_name(prop),
                None => Ok(()),
            }
        }
        _ => Ok(()),
    }
}

unsafe fn read_tracks(api: &MpvApi, handle: *mut MpvHandle) -> Vec<TrackInfo> {
    let mut out = Vec::new();
    let node_ptr = match api.get_property_node(handle, "track-list") {
        Ok(n) => n,
        Err(_) => return out,
    };

    {
        let node = &*node_ptr;
        if node.format == MPV_FORMAT_NODE_ARRAY {
            let list = node.data.list;
            if !list.is_null() {
                let list_ref: &MpvNodeList = &*list;
                let num = list_ref.num.max(0) as usize;
                for i in 0..num {
                    if list_ref.values.is_null() {
                        break;
                    }
                    let item = &*list_ref.values.add(i);
                    if item.format != MPV_FORMAT_NODE_MAP {
                        continue;
                    }
                    let map = item.data.list;
                    if map.is_null() {
                        continue;
                    }
                    let map_ref: &MpvNodeList = &*map;
                    let id = ffi::map_get(map_ref, "id")
                        .and_then(|n| ffi::node_int64(n))
                        .unwrap_or(0);
                    let kind = ffi::map_get(map_ref, "type")
                        .and_then(|n| ffi::node_string(n))
                        .unwrap_or_default();
                    let title = ffi::map_get(map_ref, "title")
                        .and_then(|n| ffi::node_string(n))
                        .unwrap_or_default();
                    let lang = ffi::map_get(map_ref, "lang")
                        .and_then(|n| ffi::node_string(n))
                        .unwrap_or_default();
                    let codec = ffi::map_get(map_ref, "codec")
                        .and_then(|n| ffi::node_string(n))
                        .unwrap_or_default();
                    let selected = ffi::map_get(map_ref, "selected")
                        .and_then(|n| ffi::node_flag(n))
                        .unwrap_or(false);
                    let external = ffi::map_get(map_ref, "external")
                        .and_then(|n| ffi::node_flag(n))
                        .unwrap_or(false);
                    out.push(TrackInfo {
                        id,
                        kind,
                        title,
                        lang,
                        codec,
                        selected,
                        external,
                    });
                }
            }
        }
    }

    api.free_node_contents(node_ptr);
    drop(Box::from_raw(node_ptr));
    out
}

unsafe fn refresh_snapshot(api: &MpvApi, handle: *mut MpvHandle, snap: &mut PlayerSnapshot) {
    snap.position = api.get_property_f64(handle, "time-pos").unwrap_or(0.0);
    snap.duration = api.get_property_f64(handle, "duration").unwrap_or(0.0);
    snap.pause = api.get_property_flag(handle, "pause").unwrap_or(true);
    snap.eof = api.get_property_flag(handle, "eof-reached").unwrap_or(false);
    snap.speed = api.get_property_f64(handle, "speed").unwrap_or(1.0);
    snap.volume = api.get_property_f64(handle, "volume").unwrap_or(100.0);
    snap.mute = api.get_property_flag(handle, "mute").unwrap_or(false);
    snap.hwdec = api
        .get_property_string(handle, "hwdec-current")
        .unwrap_or_else(|_| "no".to_string());
    snap.vo = api
        .get_property_string(handle, "vo-current")
        .unwrap_or_default();
    snap.video_w = api
        .get_property_f64(handle, "width")
        .unwrap_or(0.0)
        .max(0.0) as i64;
    snap.video_h = api
        .get_property_f64(handle, "height")
        .unwrap_or(0.0)
        .max(0.0) as i64;
    snap.idle = api
        .get_property_flag(handle, "idle-active")
        .unwrap_or(snap.idle);
    snap.file_loaded = api
        .get_property_flag(handle, "file-loaded")
        .unwrap_or(snap.file_loaded);
    snap.hls_bitrate = api
        .get_property_string(handle, "hls-bitrate")
        .unwrap_or_else(|_| snap.hls_bitrate.clone());
    snap.demuxer_cache_duration = api
        .get_property_f64(handle, "demuxer-cache-duration")
        .unwrap_or(0.0)
        .max(0.0);
    snap.tracks = read_tracks(api, handle);
}

/// Wire property observers so the event thread receives change notifications.
unsafe fn observe_core(api: &MpvApi, handle: *mut MpvHandle) {
    let pairs: &[(u64, &str, i32)] = &[
        (1, "time-pos", ffi::MPV_FORMAT_DOUBLE),
        (2, "duration", ffi::MPV_FORMAT_DOUBLE),
        (3, "pause", MPV_FORMAT_FLAG),
        (4, "eof-reached", MPV_FORMAT_FLAG),
        (5, "track-list", ffi::MPV_FORMAT_NODE),
        (6, "hwdec-current", MPV_FORMAT_STRING),
        (7, "speed", ffi::MPV_FORMAT_DOUBLE),
        (8, "volume", ffi::MPV_FORMAT_DOUBLE),
    ];
    for (id, name, fmt) in pairs {
        let _ = api.observe_property(handle, *id, name, *fmt);
    }
}

/// Make the WebView chrome see-through so the mpv `wid` child shows behind it.
/// Currently unused: the host is HWND_TOP above the webview (see host.rs).
#[allow(dead_code)]
fn set_webview_transparent(app: &AppHandle, transparent: bool) {
    if let Some(window) = app.get_webview_window("main") {
        let color = if transparent {
            Some(tauri::window::Color(0, 0, 0, 0))
        } else {
            Some(tauri::window::Color(0, 0, 0, 255))
        };
        let _ = window.set_background_color(color);
    }
}

/// Open `url` in a fresh libmpv session bound to a child HWND of `parent_hwnd`.
///
/// `external_audio_urls` are attached via `MPV_FORMAT_NODE_ARRAY` (`audio-files`).
/// `hls_options` configures `hls-bitrate`, `sub-files`, and `sub-auto`.
pub fn open(
    app: AppHandle,
    url: String,
    parent_hwnd: isize,
    start_at: Option<f64>,
    external_audio_urls: Vec<String>,
    hls_options: OpenPlayerHlsOptions,
) -> Result<(), String> {
    // Tear down any previous session *outside* the new one's lock (join-safe).
    destroy();

    let validated_bitrate = match hls_options.hls_bitrate.as_deref().map(str::trim) {
        Some("") | None => "max".to_string(),
        Some(raw) => validate_hls_bitrate(raw)?,
    };
    let audio_urls: Vec<String> = external_audio_urls
        .into_iter()
        .filter(|u| !u.trim().is_empty())
        .collect();
    let sub_urls: Vec<String> = hls_options
        .external_sub_urls
        .into_iter()
        .filter(|u| !u.trim().is_empty())
        .collect();

    let api = match super::load_api_with_app(Some(&app)) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("[player] load libmpv failed: {e}");
            return Err(e);
        }
    };
    let host = HostWindow::create(parent_hwnd)?;

    let handle = unsafe { api.create()? };

    // Options must be set before initialize.
    // vo=libmpv: render API into an offscreen GL target (see `gl.rs` +
    // `frames.rs`) — the page canvas receives the pixels, so HTML chrome can
    // freely overlay the video (no HWND z-order fights with WebView2).
    if let Err(e) = unsafe { api.set_option_string(handle, "vo", "libmpv") } {
        unsafe { api.terminate_destroy(handle) };
        return Err(e);
    }

    // HW decode with automatic software fallback (hwdec=auto-safe).
    if let Err(e) = unsafe { api.set_option_string(handle, "hwdec", "auto-safe") } {
        unsafe { api.terminate_destroy(handle) };
        return Err(e);
    }

    // Keep the last frame at EOF; no OSC/input (UI owns controls).
    let _ = unsafe { api.set_option_string(handle, "keep-open", "yes") };
    let _ = unsafe { api.set_option_string(handle, "osc", "no") };
    let _ = unsafe { api.set_option_string(handle, "input-default-bindings", "no") };
    let _ = unsafe { api.set_option_string(handle, "input-cursor", "no") };
    // High-quality OpenGL/libmpv scaling and dithering into the RGBA8 FBO.
    let _ = unsafe { api.set_option_string(handle, "scale", "lanczos") };
    let _ = unsafe { api.set_option_string(handle, "cscale", "lanczos") };
    let _ = unsafe { api.set_option_string(handle, "dscale", "lanczos") };
    let _ = unsafe { api.set_option_string(handle, "correct-downscaling", "yes") };
    let _ = unsafe { api.set_option_string(handle, "linear-downscaling", "yes") };
    let _ = unsafe { api.set_option_string(handle, "sigmoid-upscaling", "yes") };
    let _ = unsafe { api.set_option_string(handle, "dither-depth", "auto") };
    // Slow object storage: buckets.ru roundtrips of several seconds are normal
    // (see the s3-check timeout note in the backend), so give the HTTP layer
    // headroom instead of ffmpeg's few-second default and allow HLS segment retries.
    let _ = unsafe { api.set_option_string(handle, "network-timeout", "60") };
    let _ = unsafe { api.set_option_string(handle, "demuxer-lavf-o", LAVF_DEMUXER_OPTS) };
    // HLS bitrate selection ("max" = highest quality / 1080p by default, "no" = ABR, or explicit bps cap).
    let _ = unsafe { api.set_option_string(handle, "hls-bitrate", &validated_bitrate) };

    // External audio & subtitle tracks via MPV_FORMAT_NODE_ARRAY so colons in
    // `https://` URLs and query parameters are never split.
    if !audio_urls.is_empty() {
        let _ = unsafe { api.set_option_stringlist(handle, "audio-files", &audio_urls) };
    }
    if !sub_urls.is_empty() {
        let _ = unsafe { api.set_option_stringlist(handle, "sub-files", &sub_urls) };
    }
    if !sub_urls.is_empty() || hls_options.prefer_subs_off == Some(true) {
        let _ = unsafe { api.set_option_string(handle, "sub-auto", "no") };
    }
    // Do NOT forward JWT in `http-header-fields`: HLS playlists authenticate via
    // media-scoped read-only `?st=` and segments/subtitles go directly to S3.

    if let Err(e) = unsafe { api.initialize(handle) } {
        unsafe { api.terminate_destroy(handle) };
        return Err(e);
    }

    // Subscribe to warn-level log messages so HTTP 401/403 expiry on `?st=` or
    // S3 presigned URLs triggers automatic token refresh + seamless reload.
    let _ = unsafe { api.request_log_messages(handle, "warn") };

    // Size the hidden GL anchor window to the default render target; the
    // frontend overrides this via `player_sync_size` with the canvas size.
    host.fit_parent();
    unsafe { observe_core(&api, handle) };

    if let Some(secs) = start_at {
        if secs.is_finite() && secs > 0.0 {
            let _ = unsafe { api.set_property_f64(handle, "start", secs) };
        }
    }

    let mut snapshot = PlayerSnapshot {
        url: url.clone(),
        hls_bitrate: validated_bitrate,
        ..Default::default()
    };

    // Load the media URL (HLS master.m3u8, presigned VOD, or progressive).
    let load_error =
        unsafe { api.command(handle, &["loadfile", url.as_str(), "replace"]) }.err();
    let load_error_text = load_error.map(|detail| {
        eprintln!("[player] loadfile failed: {detail}");
        format!("{OPEN_FAILED_ERROR}: {detail}")
    });
    if let Some(text) = &load_error_text {
        snapshot.error = Some(text.clone());
        snapshot.pause = true;
    }
    unsafe { refresh_snapshot(&api, handle, &mut snapshot) };
    if let Some(text) = load_error_text {
        snapshot.error = Some(text);
    }
    emit_state(&app, &snapshot);

    let shared: SharedSnapshot = Arc::new(Mutex::new(snapshot));
    let pending_restore: Arc<Mutex<Option<PendingTrackRestore>>> = Arc::new(Mutex::new(None));
    let stop = Arc::new(AtomicBool::new(false));

    let thread_api = api.clone();
    let thread_app = app.clone();
    let thread_stop = stop.clone();
    let thread_snap = shared.clone();
    let thread_restore = pending_restore.clone();
    let thread_handle = SendHandle(handle);
    let event_thread = std::thread::spawn(move || {
        event_loop(
            thread_api,
            thread_handle,
            thread_app,
            thread_stop,
            thread_snap,
            thread_restore,
        );
    });

    // Offscreen render loop: mpv → GL → frame stream (page canvas).
    let (anchor_w, anchor_h) = host.client_size();
    let (clamped_w, clamped_h) = clamp_render_dimensions(anchor_w, anchor_h, RENDER_MAX_WIDTH, RENDER_MAX_HEIGHT);
    let render_size = RenderSize::new(clamped_w, clamped_h);
    let render_stop = Arc::new(AtomicBool::new(false));
    let render_thread = {
        let api = api.clone();
        let handle = SendHandle(handle);
        let hwnd = host.hwnd();
        let render_app = app.clone();
        let size = render_size.clone();
        let hub = frames::hub();
        let stop = render_stop.clone();
        std::thread::spawn(move || {
            render_loop(api, handle, hwnd, render_app, size, hub, stop);
        })
    };
    let _ = frames::ensure_started();

    let inner = SessionInner {
        api,
        handle,
        host,
        app,
        stop,
        snapshot: shared,
        pending_restore,
        event_thread: Some(event_thread),
        render_stop,
        render_thread: Some(render_thread),
        render_size,
    };

    // Store only after the thread is running; destroy() joins without holding
    // this mutex (see `destroy`).
    if let Ok(mut guard) = session().inner.lock() {
        *guard = Some(inner);
    }
    Ok(())
}

/// Tear down a session. `inner` must already be removed from `SESSION`.
fn teardown(mut inner: SessionInner) {
    // Stop the render loop first: it owns the GL context and the mpv render
    // context, which must be freed before the mpv handle is destroyed.
    inner.render_stop.store(true, Ordering::SeqCst);
    if let Some(handle) = inner.render_thread.take() {
        let _ = handle.join();
    }
    // Signal the event loop next, then join *before* destroying the mpv
    // handle: the loop may still call get_property until it observes `stop`
    // (wait_event timeout is 0.25s). Destroying first is a use-after-free.
    inner.stop.store(true, Ordering::SeqCst);
    if let Some(handle) = inner.event_thread.take() {
        // Never called while holding `SESSION` — the event loop uses its own
        // snapshot lock and would otherwise deadlock on join.
        let _ = handle.join();
    }
    unsafe {
        inner.api.terminate_destroy(inner.handle);
    }
    inner.host.destroy();
}

/// Tear down the player (window close / route leave). Safe when idle.
pub fn destroy() {
    let taken = match session().inner.lock() {
        Ok(mut guard) => guard.take(),
        Err(poisoned) => poisoned.into_inner().take(),
    };
    if let Some(inner) = taken {
        teardown(inner);
    }
}

/// Latest snapshot for `player_get_state` / the first paint after mount.
pub fn current_state() -> PlayerSnapshot {
    let inner = match session().inner.lock() {
        Ok(guard) => guard.as_ref().map(|s| s.snapshot.clone()),
        Err(poisoned) => poisoned
            .into_inner()
            .as_ref()
            .map(|s| s.snapshot.clone()),
    };
    match inner {
        Some(shared) => shared.lock().map(|s| s.clone()).unwrap_or_default(),
        None => PlayerSnapshot::default(),
    }
}

fn with_session<T>(
    f: impl FnOnce(&MpvApi, *mut MpvHandle, &SharedSnapshot) -> Result<T, String>,
) -> Result<T, String> {
    let mut guard = session()
        .inner
        .lock()
        .map_err(|e| format!("player lock: {e}"))?;
    let inner = guard.as_mut().ok_or("Плеер не запущен")?;
    // Split borrows: api/handle are read-only, snapshot is shared.
    let api = inner.api.clone();
    let handle = inner.handle;
    let shared = inner.snapshot.clone();
    let app = inner.app.clone();
    let out = f(api.as_ref(), handle, &shared)?;
    if let Ok(snap) = shared.lock() {
        emit_state(&app, &snap);
    }
    Ok(out)
}

pub fn play() -> Result<(), String> {
    with_session(|api, handle, shared| unsafe {
        api.set_property_flag(handle, "pause", false)?;
        if let Ok(mut snap) = shared.lock() {
            snap.pause = false;
            snap.eof = false;
        }
        Ok(())
    })
}

pub fn pause() -> Result<(), String> {
    with_session(|api, handle, shared| unsafe {
        api.set_property_flag(handle, "pause", true)?;
        if let Ok(mut snap) = shared.lock() {
            snap.pause = true;
        }
        Ok(())
    })
}

pub fn toggle_pause() -> Result<(), String> {
    with_session(|api, handle, shared| {
        let paused = unsafe { api.get_property_flag(handle, "pause") }.unwrap_or(true);
        unsafe { api.set_property_flag(handle, "pause", !paused)? };
        if let Ok(mut snap) = shared.lock() {
            snap.pause = !paused;
        }
        Ok(())
    })
}

/// Absolute seek to `seconds` (clamped to duration + progressive ceiling).
///
/// Progressive ceiling is a process-global (seconds) set via
/// `set_max_seekable_sec` from the playback poll. It is **not** held in
/// `SESSION` so `seek` cannot deadlock with `with_session`.
pub fn seek(seconds: f64) -> Result<(), String> {
    with_session(|api, handle, shared| {
        let duration = shared
            .lock()
            .map(|s| s.duration)
            .unwrap_or(0.0);
        let mut target = clamp_seek(seconds, duration);
        if let Some(ceiling) = max_seekable_sec() {
            target = target.min(ceiling);
        }
        unsafe { api.set_property_f64(handle, "time-pos", target)? };
        if let Ok(mut snap) = shared.lock() {
            snap.position = target;
            snap.eof = false;
        }
        Ok(())
    })
}

/// Bits of the progressive seek ceiling in seconds (`f64`).
/// `0` means unlimited (VOD / unknown).
fn max_seekable_sec_bits() -> &'static std::sync::atomic::AtomicU64 {
    static BITS: OnceLock<std::sync::atomic::AtomicU64> = OnceLock::new();
    BITS.get_or_init(|| std::sync::atomic::AtomicU64::new(0))
}

/// Current progressive seek ceiling in seconds, or `None` when unrestricted.
pub fn max_seekable_sec() -> Option<f64> {
    let bits = max_seekable_sec_bits().load(Ordering::SeqCst);
    if bits == 0 {
        return None;
    }
    let value = f64::from_bits(bits);
    if value.is_finite() && value > 0.0 {
        Some(value)
    } else {
        None
    }
}

/// Update the progressive seek ceiling in seconds (`None` clears it for VOD).
pub fn set_max_seekable_sec(seconds: Option<f64>) {
    let bits = match seconds {
        Some(s) if s.is_finite() && s > 0.0 => s.to_bits(),
        _ => 0,
    };
    max_seekable_sec_bits().store(bits, Ordering::SeqCst);
}

pub fn set_speed(speed: f64) -> Result<(), String> {
    with_session(|api, handle, shared| {
        let v = clamp_speed(speed);
        unsafe { api.set_property_f64(handle, "speed", v)? };
        if let Ok(mut snap) = shared.lock() {
            snap.speed = v;
        }
        Ok(())
    })
}

pub fn set_volume(volume: f64) -> Result<(), String> {
    with_session(|api, handle, shared| {
        let v = if volume.is_finite() {
            volume.clamp(0.0, 100.0)
        } else {
            100.0
        };
        unsafe { api.set_property_f64(handle, "volume", v)? };
        if let Ok(mut snap) = shared.lock() {
            snap.volume = v;
            if v > 0.0 && snap.mute {
                let _ = unsafe { api.set_property_flag(handle, "mute", false) };
                snap.mute = false;
            }
        }
        Ok(())
    })
}

pub fn set_mute(mute: bool) -> Result<(), String> {
    with_session(|api, handle, shared| unsafe {
        api.set_property_flag(handle, "mute", mute)?;
        if let Ok(mut snap) = shared.lock() {
            snap.mute = mute;
        }
        Ok(())
    })
}

/// Select an audio track by mpv track id (`0`/negative disables audio).
pub fn set_audio_track(id: i64) -> Result<(), String> {
    with_session(|api, handle, shared| {
        let value = if id <= 0 {
            "no".to_string()
        } else {
            id.to_string()
        };
        unsafe { api.set_property_string(handle, "aid", &value)? };
        if let Ok(mut snap) = shared.lock() {
            for t in snap.tracks.iter_mut() {
                if t.kind == "audio" {
                    t.selected = t.id == id && id > 0;
                }
            }
        }
        Ok(())
    })
}

/// Select a subtitle track by id; `None` (or `<= 0`) turns subtitles off.
pub fn set_subtitle_track(id: Option<i64>) -> Result<(), String> {
    with_session(|api, handle, shared| {
        let id = id.unwrap_or(0);
        let value = if id <= 0 {
            "no".to_string()
        } else {
            id.to_string()
        };
        unsafe { api.set_property_string(handle, "sid", &value)? };
        if let Ok(mut snap) = shared.lock() {
            for t in snap.tracks.iter_mut() {
                if t.kind == "sub" {
                    t.selected = t.id == id && id > 0;
                }
            }
        }
        Ok(())
    })
}

/// Set HLS bitrate selection (`"no"`, `"min"`, `"max"`, or positive integer bps).
///
/// libmpv / FFmpeg's HLS demuxer reads `hls-bitrate` only when opening a playlist
/// (`read_header`); setting the property on an active HLS stream is a no-op.
/// Therefore, when a media URL is currently open, we set `hls-bitrate` and perform
/// an in-place `loadfile <url> replace` preserving position, pause state, audio
/// track, and subtitle track.
pub fn set_hls_bitrate(bitrate: String) -> Result<(), String> {
    let validated = validate_hls_bitrate(&bitrate)?;
    let mut guard = session()
        .inner
        .lock()
        .map_err(|e| format!("player lock: {e}"))?;
    let inner = guard.as_mut().ok_or("Плеер не запущен")?;

    let api = inner.api.clone();
    let handle = inner.handle;
    let shared = inner.snapshot.clone();
    let app = inner.app.clone();
    let pending_restore = inner.pending_restore.clone();

    unsafe {
        api.set_property_string(handle, "hls-bitrate", &validated)?;

        let (url, fallback_pos, fallback_pause, was_loaded) = shared
            .lock()
            .map(|s| (s.url.clone(), s.position, s.pause, s.file_loaded))
            .unwrap_or_default();

        if !url.trim().is_empty() {
            let pos = api
                .get_property_f64(handle, "time-pos")
                .ok()
                .filter(|v| v.is_finite() && *v >= 0.0)
                .unwrap_or(fallback_pos);
            let paused = api
                .get_property_flag(handle, "pause")
                .unwrap_or(fallback_pause);
            let cur_aid = api
                .get_property_string(handle, "aid")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty() && s != "no" && s != "auto");
            let cur_sid = api
                .get_property_string(handle, "sid")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());

            if let Ok(mut restore) = pending_restore.lock() {
                *restore = Some(PendingTrackRestore {
                    aid: cur_aid,
                    sid: cur_sid,
                    pause: Some(paused),
                });
            }

            if pos.is_finite() && pos > 0.0 {
                let _ = api.set_property_string(handle, "start", &format!("{pos:.3}"));
            } else {
                let _ = api.set_property_string(handle, "start", "0.000");
            }
            let _ = api.set_property_flag(handle, "pause", paused);
            api.command(handle, &["loadfile", &url, "replace"])?;

            if let Ok(mut snap) = shared.lock() {
                snap.hls_bitrate = validated;
                snap.position = if pos.is_finite() { pos.max(0.0) } else { 0.0 };
                snap.pause = paused;
                snap.eof = false;
                snap.error = None;
                snap.url_expired = false;
                snap.last_http_status = None;
                if was_loaded {
                    snap.file_loaded = false;
                }
            }
        } else if let Ok(mut snap) = shared.lock() {
            snap.hls_bitrate = validated;
        }

        if let Ok(snap) = shared.lock() {
            emit_state(&app, &snap);
        }
    }
    Ok(())
}

/// Dynamically attach an external subtitle track (`.ass`/`.ssa`/`.srt`/`.vtt`).
pub fn add_subtitle(
    url: String,
    title: Option<String>,
    lang: Option<String>,
    select: Option<bool>,
) -> Result<(), String> {
    if url.trim().is_empty() {
        return Err("subtitle url is empty".to_string());
    }
    let select_mode = if select.unwrap_or(true) {
        "select"
    } else {
        "auto"
    };
    let title = title.unwrap_or_default();
    let lang = lang.unwrap_or_default();
    with_session(|api, handle, shared| {
        unsafe {
            api.command(handle, &["sub-add", &url, select_mode, &title, &lang])?;
            if let Ok(mut snap) = shared.lock() {
                snap.tracks = read_tracks(api, handle);
            }
        }
        Ok(())
    })
}

/// Dynamically attach an external audio track (`.ac3`/`.m4a`/`.aac`).
pub fn add_audio(
    url: String,
    title: Option<String>,
    lang: Option<String>,
    select: Option<bool>,
) -> Result<(), String> {
    if url.trim().is_empty() {
        return Err("audio url is empty".to_string());
    }
    let select_mode = if select.unwrap_or(false) {
        "select"
    } else {
        "auto"
    };
    let title = title.unwrap_or_default();
    let lang = lang.unwrap_or_default();
    with_session(|api, handle, shared| {
        unsafe {
            api.command(handle, &["audio-add", &url, select_mode, &title, &lang])?;
            if let Ok(mut snap) = shared.lock() {
                snap.tracks = read_tracks(api, handle);
            }
        }
        Ok(())
    })
}

/// Seamlessly reload the current file (`loadfile <url> replace`) at `start_at`
/// without destroying `MpvHandle`, WGL/GL context, FBO, render thread, or
/// loopback frame stream.
pub fn reload(
    url: String,
    start_at: Option<f64>,
    external_audio_urls: Vec<String>,
    external_sub_urls: Vec<String>,
    hls_bitrate: Option<String>,
    pause: Option<bool>,
) -> Result<(), String> {
    if url.trim().is_empty() {
        return Err(OPEN_FAILED_ERROR.to_string());
    }
    let validated_bitrate = match hls_bitrate.as_deref() {
        Some(raw) => Some(validate_hls_bitrate(raw)?),
        None => None,
    };
    let audio_urls: Vec<String> = external_audio_urls
        .into_iter()
        .filter(|u| !u.trim().is_empty())
        .collect();
    let sub_urls: Vec<String> = external_sub_urls
        .into_iter()
        .filter(|u| !u.trim().is_empty())
        .collect();

    let mut guard = session()
        .inner
        .lock()
        .map_err(|e| format!("player lock: {e}"))?;
    let inner = guard.as_mut().ok_or("Плеер не запущен")?;
    let api = inner.api.clone();
    let handle = inner.handle;
    let shared = inner.snapshot.clone();
    let app = inner.app.clone();
    if let Ok(mut restore) = inner.pending_restore.lock() {
        *restore = None;
    }

    unsafe {
        // Clear previous external track lists before applying the fresh URLs.
        let _ = api.set_property_flag(handle, "audio-files-clr", true);
        let _ = api.set_property_flag(handle, "sub-files-clr", true);
        if !audio_urls.is_empty() {
            let _ = api.set_property_stringlist(handle, "audio-files", &audio_urls);
        }
        if !sub_urls.is_empty() {
            let _ = api.set_property_stringlist(handle, "sub-files", &sub_urls);
        }
        if let Some(ref br) = validated_bitrate {
            let _ = api.set_property_string(handle, "hls-bitrate", br);
        }

        let start_sec = start_at.filter(|s| s.is_finite() && *s > 0.0).unwrap_or(0.0);
        let _ = api.set_property_string(handle, "start", &format!("{start_sec:.3}"));
        let target_pause = pause.unwrap_or(false);
        let _ = api.set_property_flag(handle, "pause", target_pause);

        api.command(handle, &["loadfile", &url, "replace"])?;

        if let Ok(mut snap) = shared.lock() {
            snap.url = url.clone();
            snap.position = start_sec;
            snap.pause = target_pause;
            snap.eof = false;
            snap.error = None;
            snap.url_expired = false;
            snap.last_http_status = None;
            snap.file_loaded = false;
            if let Some(br) = validated_bitrate {
                snap.hls_bitrate = br;
            }
            emit_state(&app, &snap);
        }
    }
    Ok(())
}

pub fn list_tracks() -> Result<Vec<TrackInfo>, String> {
    with_session(|api, handle, shared| {
        let tracks = unsafe { read_tracks(api, handle) };
        if let Ok(mut snap) = shared.lock() {
            snap.tracks = tracks.clone();
        }
        Ok(tracks)
    })
}

/* ------------------------------------------------- extension bridge (S2.5) */

/// Read any mpv property as its string form (extension bridge).
pub fn bridge_get_property(name: &str) -> Result<String, String> {
    if name.is_empty() {
        return Err("property name is empty".to_string());
    }
    with_session(|api, handle, _shared| unsafe {
        api.get_property_string(handle, name)
    })
}

/// Write any mpv property except the reserved render-surface names.
pub fn bridge_set_property(name: &str, value: PropertyValue) -> Result<(), String> {
    guard_property_name(name)?;
    with_session(|api, handle, _shared| unsafe {
        match value {
            PropertyValue::Str(v) => api.set_property_string(handle, name, &v),
            PropertyValue::Num(v) => api.set_property_f64(handle, name, v),
            PropertyValue::Flag(v) => api.set_property_flag(handle, name, v),
        }
    })
}

/// Run an mpv command; scalar results come back as text, otherwise `None`.
pub fn bridge_command(args: &[String]) -> Result<Option<String>, String> {
    guard_command_args(args)?;
    with_session(|api, handle, _shared| unsafe {
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        api.command_result(handle, &refs)
    })
}

/// Toggle/set fullscreen on the Tauri window (video surface follows via resize).
pub fn set_fullscreen(app: &AppHandle, enabled: bool) -> Result<(), String> {
    let window = app
        .get_webview_window("main")
        .ok_or_else(|| "player: main window not found".to_string())?;
    window
        .set_fullscreen(enabled)
        .map_err(|e| format!("fullscreen: {e}"))?;

    sync_host_size();

    if let Ok(guard) = session().inner.lock() {
        if let Some(inner) = guard.as_ref() {
            if let Ok(mut snap) = inner.snapshot.lock() {
                snap.fullscreen = enabled;
                emit_state(&inner.app, &snap);
            }
        }
    }
    Ok(())
}

pub fn toggle_fullscreen(app: &AppHandle) -> Result<(), String> {
    let window = app
        .get_webview_window("main")
        .ok_or_else(|| "player: main window not found".to_string())?;
    let current = window
        .is_fullscreen()
        .map_err(|e| format!("fullscreen: {e}"))?;
    set_fullscreen(app, !current)
}

/// Keep the mpv child window on the last known video rect (legacy fit when the
/// DOM has not supplied one yet). Called after window resize / fullscreen.
pub fn sync_host_size() {
    if let Ok(mut guard) = session().inner.lock() {
        if let Some(inner) = guard.as_mut() {
            inner.host.fit_parent();
        }
    }
}

/// Size the frame stream render target (JS `player_sync_size`, physical px).
/// Applies a uniform even-dimension clamp to 1920×1080 (preserving aspect
/// ratio so mpv `osd-dimensions` and `PipWindow` layout stay consistent).
pub fn sync_host_rect(_x: i32, _y: i32, width: i32, height: i32) {
    let (clamped_w, clamped_h) =
        clamp_render_dimensions(width, height, RENDER_MAX_WIDTH, RENDER_MAX_HEIGHT);
    if let Ok(mut guard) = session().inner.lock() {
        if let Some(inner) = guard.as_mut() {
            inner.render_size.set(clamped_w, clamped_h);
            inner.host.set_video_rect(0, 0, clamped_w, clamped_h);
        }
    }
}

/* ------------------------------------------------------------- event loop */

fn event_loop(
    api: Arc<MpvApi>,
    handle: SendHandle,
    app: AppHandle,
    stop: Arc<AtomicBool>,
    snapshot: SharedSnapshot,
    pending_restore: Arc<Mutex<Option<PendingTrackRestore>>>,
) {
    let handle = handle.0;
    let mut last_emit = Instant::now() - Duration::from_secs(1);
    let mut pending_emit = false;
    let mut last_http_err: Option<(u16, Instant)> = None;
    let mut last_expired_emit: Option<Instant> = None;

    let mut emit_url_expired = |position: f64, status: u16| {
        let now = Instant::now();
        let cooled_down = last_expired_emit
            .map(|prev| now.duration_since(prev) >= URL_EXPIRED_COOLDOWN)
            .unwrap_or(true);
        if cooled_down {
            last_expired_emit = Some(now);
            let _ = app.emit(
                PLAYER_URL_EXPIRED_EVENT,
                PlayerUrlExpiredPayload {
                    position,
                    reason: format!("http_{status}"),
                },
            );
        }
    };

    loop {
        if stop.load(Ordering::SeqCst) {
            break;
        }

        let event = unsafe { api.wait_event(handle, 0.25) };
        if !event.is_null() {
            let event_id = unsafe { (*event).event_id };
            match event_id {
                MPV_EVENT_SHUTDOWN => break,
                MPV_EVENT_LOG_MESSAGE => {
                    let msg_opt = unsafe {
                        let data = (*event).data as *const ffi::MpvEventLogMessage;
                        if data.is_null() {
                            None
                        } else {
                            let prefix = ffi::cstr_from_ptr((*data).prefix).unwrap_or_default();
                            let text = ffi::cstr_from_ptr((*data).text).unwrap_or_default();
                            Some((prefix, text))
                        }
                    };
                    if let Some((prefix, text)) = msg_opt {
                        if let Some(status) = detect_http_auth_error(&prefix, &text) {
                            last_http_err = Some((status, Instant::now()));
                            let pos = if let Ok(mut snap) = snapshot.lock() {
                                snap.last_http_status = Some(status);
                                snap.url_expired = true;
                                snap.position
                            } else {
                                0.0
                            };
                            emit_url_expired(pos, status);
                        }
                    }
                }
                MPV_EVENT_END_FILE => {
                    let (reason, code) = unsafe {
                        let data = (*event).data as *const ffi::MpvEventEndFile;
                        if data.is_null() {
                            (0, 0)
                        } else {
                            ((*data).reason, (*data).error)
                        }
                    };
                    if reason == MPV_END_FILE_REASON_ERROR {
                        let fresh_http = last_http_err.and_then(|(status, ts)| {
                            if ts.elapsed() <= HTTP_ERROR_FRESH_WINDOW {
                                Some(status)
                            } else {
                                None
                            }
                        });
                        let pos = snapshot.lock().map(|s| s.position).unwrap_or(0.0);
                        if let Some(status) = fresh_http {
                            // Notify JS immediately to refresh token + reload
                            // without flashing the error screen first.
                            emit_url_expired(pos, status);
                        }
                        if let Ok(mut snap) = snapshot.lock() {
                            if let Some(status) = fresh_http {
                                snap.last_http_status = Some(status);
                                snap.url_expired = true;
                                snap.pause = true;
                                emit_state(&app, &snap);
                            } else {
                                // Keep the real mpv reason (timeout / HTTP error /
                                // unsupported...) instead of one opaque string.
                                let detail = api.error_text(code);
                                eprintln!("[player] open failed: code={code} {detail}");
                                snap.error = Some(format!("{OPEN_FAILED_ERROR}: {detail}"));
                                snap.pause = true;
                                snap.file_loaded = false;
                                emit_state(&app, &snap);
                            }
                        }
                    } else if reason == MPV_END_FILE_REASON_EOF {
                        if let Ok(mut snap) = snapshot.lock() {
                            snap.eof = true;
                            snap.pause = true;
                            emit_state(&app, &snap);
                        }
                    }
                }
                MPV_EVENT_FILE_LOADED
                | MPV_EVENT_PLAYBACK_RESTART
                | MPV_EVENT_TRACKS_CHANGED => {
                    if event_id == MPV_EVENT_FILE_LOADED {
                        let restore_opt = pending_restore
                            .lock()
                            .ok()
                            .and_then(|mut g| g.take());
                        if let Some(restore) = restore_opt {
                            unsafe {
                                if let Some(ref aid) = restore.aid {
                                    let cur = api.get_property_string(handle, "aid").unwrap_or_default();
                                    if cur.trim() != aid.as_str() {
                                        let _ = api.set_property_string(handle, "aid", aid);
                                    }
                                }
                                if let Some(ref sid) = restore.sid {
                                    let cur = api.get_property_string(handle, "sid").unwrap_or_default();
                                    if cur.trim() != sid.as_str() {
                                        let _ = api.set_property_string(handle, "sid", sid);
                                    }
                                }
                                if let Some(p) = restore.pause {
                                    let _ = api.set_property_flag(handle, "pause", p);
                                }
                            }
                        }
                    }
                    if let Ok(mut snap) = snapshot.lock() {
                        unsafe {
                            refresh_snapshot(&api, handle, &mut snap);
                        }
                        snap.error = None;
                        snap.url_expired = false;
                        if event_id == MPV_EVENT_FILE_LOADED {
                            snap.last_http_status = None;
                            last_http_err = None;
                        }
                        snap.file_loaded =
                            event_id == MPV_EVENT_FILE_LOADED || snap.file_loaded;
                        emit_state(&app, &snap);
                        last_emit = Instant::now();
                        pending_emit = false;
                    }
                }
                MPV_EVENT_PAUSE | MPV_EVENT_UNPAUSE | MPV_EVENT_IDLE => {
                    if let Ok(mut snap) = snapshot.lock() {
                        unsafe {
                            refresh_snapshot(&api, handle, &mut snap);
                        }
                        emit_state(&app, &snap);
                        last_emit = Instant::now();
                        pending_emit = false;
                    }
                }
                MPV_EVENT_PROPERTY_CHANGE => {
                    // time-pos / duration stream in; throttle the JS emit.
                    if let Ok(mut snap) = snapshot.lock() {
                        unsafe {
                            refresh_snapshot(&api, handle, &mut snap);
                        }
                        pending_emit = true;
                    }
                }
                _ => {}
            }
        }

        // Flush throttled progress emits. Must run every iteration, not only on
        // wait_event timeouts: during playback time-pos events stream in
        // continuously and the timeout branch is never reached — the clock
        // would freeze except on pause/unpause.
        if pending_emit && last_emit.elapsed() >= Duration::from_millis(250) {
            if let Ok(snap) = snapshot.lock() {
                emit_state(&app, &snap);
            }
            last_emit = Instant::now();
            pending_emit = false;
        }
    }
}

/// Parent HWND helper re-exported for commands.
pub fn main_window_hwnd(app: &AppHandle) -> Result<isize, String> {
    let window = app
        .get_webview_window("main")
        .ok_or_else(|| "player: main window not found".to_string())?;
    host::hwnd_from_tauri(&window)
}

#[cfg(test)]
mod tests {
    use super::{
        clamp_render_dimensions, clamp_seek, clamp_speed, detect_http_auth_error,
        guard_command_args, guard_property_name, sanitize_http_header_field,
        validate_hls_bitrate,
    };

    #[test]
    fn speed_clamps_to_product_range() {
        assert_eq!(clamp_speed(0.1), 0.25);
        assert_eq!(clamp_speed(0.25), 0.25);
        assert_eq!(clamp_speed(1.0), 1.0);
        assert_eq!(clamp_speed(2.0), 2.0);
        assert_eq!(clamp_speed(5.0), 2.0);
        assert_eq!(clamp_speed(f64::NAN), 1.0);
    }

    #[test]
    fn seek_clamps_into_duration() {
        assert_eq!(clamp_seek(-5.0, 100.0), 0.0);
        assert_eq!(clamp_seek(50.0, 100.0), 50.0);
        assert_eq!(clamp_seek(150.0, 100.0), 100.0);
        assert_eq!(clamp_seek(-1.0, 0.0), 0.0);
    }

    #[test]
    fn bridge_rejects_reserved_property_names() {
        assert_eq!(
            guard_property_name("wid").unwrap_err(),
            "property is reserved"
        );
        assert_eq!(
            guard_property_name("vo").unwrap_err(),
            "property is reserved"
        );
        assert_eq!(
            guard_property_name("gpu-context").unwrap_err(),
            "property is reserved"
        );
        assert_eq!(
            guard_property_name("init-options").unwrap_err(),
            "property is reserved"
        );
    }

    #[test]
    fn bridge_allows_normal_property_names() {
        assert!(guard_property_name("af").is_ok());
        assert!(guard_property_name("volume").is_ok());
        assert!(guard_property_name("lavfi").is_ok());
        assert_eq!(
            guard_property_name("").unwrap_err(),
            "property name is empty"
        );
    }

    #[test]
    fn bridge_command_cannot_write_reserved_properties() {
        let argv = |args: &[&str]| -> Vec<String> {
            args.iter().map(|s| s.to_string()).collect()
        };
        assert_eq!(
            guard_command_args(&argv(&["set", "vo", "libmpv"])).unwrap_err(),
            "property is reserved"
        );
        assert_eq!(
            guard_command_args(&argv(&["set", "wid", "123"])).unwrap_err(),
            "property is reserved"
        );
        assert_eq!(
            guard_command_args(&argv(&["cycle", "gpu-context"])).unwrap_err(),
            "property is reserved"
        );
        assert_eq!(
            guard_command_args(&argv(&["change-list", "init-options", "add", "x"]))
                .unwrap_err(),
            "property is reserved"
        );
    }

    #[test]
    fn bridge_command_guard_survives_flags_and_underscore_aliases() {
        let argv = |args: &[&str]| -> Vec<String> {
            args.iter().map(|s| s.to_string()).collect()
        };
        // mpv consumes leading command flags before the command name.
        assert_eq!(
            guard_command_args(&argv(&["no-osd", "set", "vo", "libmpv"])).unwrap_err(),
            "property is reserved"
        );
        assert_eq!(
            guard_command_args(&argv(&[
                "async", "no-osd", "repeatable", "set", "wid", "1"
            ]))
            .unwrap_err(),
            "property is reserved"
        );
        // Every mpv command flag must be skipped (cmd_flags[] in input/cmd.c).
        for flag in [
            "no-osd",
            "osd-bar",
            "osd-msg",
            "osd-msg-bar",
            "osd-auto",
            "raw",
            "expand-properties",
            "async",
            "sync",
            "repeatable",
            "nonrepeatable",
            "nonscalable",
        ] {
            assert_eq!(
                guard_command_args(&argv(&[flag, "set", "vo", "libmpv"])).unwrap_err(),
                "property is reserved"
            );
        }
        // find_cmd maps `_` to `-` in command names.
        assert_eq!(
            guard_command_args(&argv(&["cycle_values", "vo", "a", "b"])).unwrap_err(),
            "property is reserved"
        );
        assert_eq!(
            guard_command_args(&argv(&["change_list", "init-options", "add", "x"]))
                .unwrap_err(),
            "property is reserved"
        );
        assert_eq!(
            guard_command_args(&argv(&["no-osd", "cycle_values", "gpu-context", "a"]))
                .unwrap_err(),
            "property is reserved"
        );
    }

    #[test]
    fn bridge_command_allows_normal_argv() {
        let argv = |args: &[&str]| -> Vec<String> {
            args.iter().map(|s| s.to_string()).collect()
        };
        assert!(guard_command_args(&argv(&["set", "af", "loudnorm"])).is_ok());
        assert!(guard_command_args(&argv(&["af-add", "@x:lavfi[rn"])).is_ok());
        assert!(guard_command_args(&argv(&["cycle", "pause"])).is_ok());
        assert!(guard_command_args(&argv(&["print-text", "hello"])).is_ok());
        assert!(guard_command_args(&argv(&["no-osd", "set", "af", "loudnorm"])).is_ok());
        assert!(guard_command_args(&argv(&["no-osd", "print-text", "hi"])).is_ok());
        assert_eq!(
            guard_command_args(&[]).unwrap_err(),
            "command args are empty"
        );
    }

    #[test]
    fn hls_bitrate_validation_accepts_modes_and_positive_bps() {
        assert_eq!(validate_hls_bitrate("no").unwrap(), "no");
        assert_eq!(validate_hls_bitrate("MAX").unwrap(), "max");
        assert_eq!(validate_hls_bitrate(" min ").unwrap(), "min");
        assert_eq!(validate_hls_bitrate("4500000").unwrap(), "4500000");
        assert!(validate_hls_bitrate("").is_err());
        assert!(validate_hls_bitrate("0").is_err());
        assert!(validate_hls_bitrate("-1000").is_err());
        assert!(validate_hls_bitrate("4.5e6").is_err());
        assert!(validate_hls_bitrate("no,vo=libmpv").is_err());
    }

    #[test]
    fn clamp_render_dimensions_preserves_aspect_and_even_bounds() {
        // 16:9 1440p → 1080p
        assert_eq!(clamp_render_dimensions(2560, 1440, 1920, 1080), (1920, 1080));
        // 16:9 4K → 1080p
        assert_eq!(clamp_render_dimensions(3840, 2160, 1920, 1080), (1920, 1080));
        // 16:10 1440p → capped by height 1080, width preserved proportionally (1728)
        assert_eq!(clamp_render_dimensions(2560, 1600, 1920, 1080), (1728, 1080));
        // PiP smaller than cap stays untouched
        assert_eq!(clamp_render_dimensions(480, 270, 1920, 1080), (480, 270));
        // Odd inputs round to even numbers >= 2
        let (w, h) = clamp_render_dimensions(1001, 501, 1920, 1080);
        assert_eq!(w % 2, 0);
        assert_eq!(h % 2, 0);
        assert!(w >= 2 && h >= 2);
        // Degenerate inputs clamp cleanly
        assert_eq!(clamp_render_dimensions(0, -10, 1920, 1080), (2, 2));
    }

    #[test]
    fn detects_http_401_and_403_from_mpv_logs() {
        assert_eq!(
            detect_http_auth_error("ffmpeg", "https: HTTP error 403 Forbidden"),
            Some(403)
        );
        assert_eq!(
            detect_http_auth_error("hls", "Server returned 403 Forbidden (access denied)"),
            Some(403)
        );
        assert_eq!(
            detect_http_auth_error("http", "HTTP error 401 Unauthorized"),
            Some(401)
        );
        assert_eq!(
            detect_http_auth_error("ffmpeg", "Forbidden"),
            Some(403)
        );
        // Unrelated prefixes and timestamps/numbers must not false-trigger
        assert_eq!(detect_http_auth_error("cplayer", "position 403.0"), None);
        assert_eq!(
            detect_http_auth_error("ffmpeg", "buffering 4030 ms remaining"),
            None
        );
        assert_eq!(
            detect_http_auth_error("ffmpeg", "Failed to open segment 12 (503)"),
            None
        );
    }

    #[test]
    fn sanitizes_http_header_fields_against_crlf() {
        assert_eq!(
            sanitize_http_header_field("Authorization: Bearer abc"),
            Some("Authorization: Bearer abc".to_string())
        );
        assert_eq!(sanitize_http_header_field("X-Test: a\r\nInjected: b"), None);
        assert_eq!(sanitize_http_header_field("   "), None);
    }
}
