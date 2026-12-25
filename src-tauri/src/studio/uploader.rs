use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::stream;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;

/// Hard buckets.ru single-part PUT ceiling: keep every object strictly `< 120 MiB`.
pub const MAX_SINGLE_PART_BYTES: u64 = 120 * 1024 * 1024;
#[allow(dead_code)]
pub const DEFAULT_UPLOAD_CONCURRENCY: usize = 2;
/// Backend `/api/admin/uploads/{id}/presign` accepts up to 500 items per call.
pub const PRESIGN_BATCH_SIZE: usize = 400;
/// Files up to 64 MiB are read into `Bytes` so `hyper` sends exact `Content-Length`
/// (never chunked) with contiguous TLS writes — eliminates `wrap_stream` stalls on 32–48 MiB chunks.
const RAM_BUFFER_LIMIT_BYTES: u64 = 64 * 1024 * 1024;
/// Streaming chunk size for rare objects larger than `RAM_BUFFER_LIMIT_BYTES`.
const STREAM_CHUNK_BYTES: usize = 512 * 1024;

const RETRY_DELAYS_MS: &[u64] = &[1_500, 4_000, 10_000, 20_000];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PresignRequestItem {
    pub asset_id: String,
    pub relative_key: String,
    pub content_type: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PresignedSlot {
    pub asset_id: String,
    pub relative_key: String,
    pub s3_key: String,
    pub put_url: String,
    #[serde(default)]
    pub headers: HashMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PresignBatchResponse {
    pub session_id: String,
    #[serde(default)]
    pub expires_in: u64,
    pub slots: Vec<PresignedSlot>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UploadEpisodeSlot {
    pub episode_id: String,
    pub asset_id: String,
    pub season: i32,
    pub episode: i32,
    pub s3_prefix: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct UploadInitResponse {
    pub session_id: String,
    pub media_item_id: String,
    pub status: String,
    #[serde(default)]
    pub expires_at: String,
    pub episodes: Vec<UploadEpisodeSlot>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommitEpisodeAsset {
    pub episode_id: String,
    pub asset_id: String,
    pub quality: String,
    pub duration_ms: u64,
    pub total_size_bytes: u64,
    #[serde(default)]
    pub variants: Vec<String>,
    #[serde(default)]
    pub audio_tracks: Vec<String>,
    #[serde(default)]
    pub subtitle_tracks: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommitResponse {
    pub session_id: String,
    pub status: String,
    pub published: bool,
    pub media_item_id: String,
    pub assets: Vec<CommitEpisodeAsset>,
}

#[derive(Debug, Clone)]
pub struct LocalArtifactFile {
    pub relative_key: String,
    pub local_path: PathBuf,
    pub size_bytes: u64,
    pub content_type: String,
    pub is_checksums: bool,
    pub is_manifest: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UploadFailure {
    pub relative_key: String,
    pub error: String,
    pub url_expired: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UploadBatchSummary {
    pub total_files: usize,
    pub uploaded_files: usize,
    pub skipped_files: usize,
    pub uploaded_bytes: u64,
    pub elapsed_sec: f64,
    pub avg_bytes_per_sec: f64,
    pub failed: Vec<UploadFailure>,
    pub cancelled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExistingAssetCheckItem {
    pub episode_id: String,
    pub asset_id: String,
    pub season: i32,
    pub episode: i32,
    pub quality: String,
    pub status: String,
    pub source: String,
    pub total_size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExistingCheckResponse {
    pub media_id: String,
    pub assets: Vec<ExistingAssetCheckItem>,
}

/// Validate an API path/query identifier (UUID or safe slug) against URL/path injection.
pub fn validate_api_id(value: &str, label: &str) -> Result<(), String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err(format!("Некорректный идентификатор {label}"));
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(format!("Небезопасные символы в {label}"));
    }
    Ok(())
}

/// Redact presigned S3 URL query strings (signatures/credentials) from error messages before
/// logging or persisting error strings to checkpoint files on disk.
pub fn redact_presigned_urls(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find("https://").or_else(|| rest.find("http://")) {
        out.push_str(&rest[..pos]);
        let tail = &rest[pos..];
        let end = tail
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>'))
            .unwrap_or(tail.len());
        let url = &tail[..end];
        if url.contains("X-Amz-Signature=") || url.contains("X-Amz-Credential=") {
            if let Some(q) = url.find('?') {
                out.push_str(&url[..q]);
                out.push_str("?[REDACTED]");
            } else {
                out.push_str(url);
            }
        } else {
            out.push_str(url);
        }
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

/// Return canonical S3 Content-Type per `spec-hls-compiler.md` §1.4 & `spec-backend.md` §1.3.
pub fn content_type_for_key(key: &str) -> &'static str {
    let lower = key.to_ascii_lowercase();
    if lower.ends_with(".m3u8") {
        "application/vnd.apple.mpegurl"
    } else if lower.ends_with(".m4s") {
        "video/mp4"
    } else if lower.ends_with(".mp4") {
        "video/mp4"
    } else if lower.ends_with(".ts") {
        "video/mp2t"
    } else if lower.ends_with(".vtt") {
        "text/vtt; charset=utf-8"
    } else if lower.ends_with(".ass")
        || lower.ends_with(".ssa")
        || lower.ends_with(".srt")
        || lower.ends_with(".sub")
    {
        "text/plain; charset=utf-8"
    } else if lower.ends_with(".aac") {
        "audio/aac"
    } else if lower.ends_with(".m4a") {
        "audio/mp4"
    } else if lower.ends_with(".webp") {
        "image/webp"
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg"
    } else if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".json") {
        "application/json"
    } else if lower.ends_with(".ttf") {
        "font/ttf"
    } else if lower.ends_with(".otf") {
        "font/otf"
    } else if lower.ends_with(".ttc") {
        "font/collection"
    } else if lower.ends_with(".woff") {
        "font/woff"
    } else if lower.ends_with(".woff2") {
        "font/woff2"
    } else if lower.ends_with(".sha256") {
        "text/plain; charset=utf-8"
    } else {
        "application/octet-stream"
    }
}

/// Return canonical S3 Cache-Control per `spec-hls-compiler.md` §1.4.
#[allow(dead_code)]
pub fn cache_control_for_key(key: &str) -> &'static str {
    let lower = key.to_ascii_lowercase();
    if lower.ends_with(".m3u8") {
        "no-cache"
    } else if lower.ends_with(".json") {
        "no-store"
    } else {
        "private, max-age=31536000, immutable"
    }
}

/// Collect all files inside an episode directory, validate `< 120 MiB`, and sort in strict upload order:
/// 1. Quick small files (`< 2 MiB`: playlists, init.mp4, subtitles, sprites) first so progress starts immediately
/// 2. Large media chunk files sorted by descending size (stable parallel utilization)
/// 3. `checksums.sha256`
/// 4. Strictly last: `manifest.json`
pub fn collect_ordered_episode_files(episode_dir: &Path) -> Result<Vec<LocalArtifactFile>, String> {
    let mut files = Vec::new();
    walk_artifacts(episode_dir, episode_dir, &mut files)?;

    // Pre-flight single-part PUT check (< 120 MiB)
    for f in &files {
        if f.size_bytes >= MAX_SINGLE_PART_BYTES {
            return Err(format!(
                "Pre-flight: файл {} имеет размер {:.1} MiB (>= 120 MiB лимит buckets.ru).",
                f.relative_key,
                f.size_bytes as f64 / (1024.0 * 1024.0),
            ));
        }
    }

    files.sort_by(|a, b| {
        let bucket = |f: &LocalArtifactFile| -> u8 {
            if f.is_manifest {
                3
            } else if f.is_checksums {
                2
            } else if f.size_bytes < 2 * 1024 * 1024 {
                0 // fast small files first for immediate visible movement
            } else {
                1 // large media chunks
            }
        };
        bucket(a)
            .cmp(&bucket(b))
            .then_with(|| b.size_bytes.cmp(&a.size_bytes))
            .then_with(|| a.relative_key.cmp(&b.relative_key))
    });
    Ok(files)
}

fn walk_artifacts(
    root: &Path,
    dir: &Path,
    out: &mut Vec<LocalArtifactFile>,
) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|e| format!("Не удалось прочитать каталог {dir:?}: {e}"))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if path.is_dir() {
            walk_artifacts(root, &path, out)?;
        } else if path.is_file() {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            if rel.ends_with(".tmp_write") {
                continue;
            }
            let size_bytes = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            let content_type = content_type_for_key(&rel).to_string();
            let is_manifest = rel == "manifest.json";
            let is_checksums = rel == "checksums.sha256";
            out.push(LocalArtifactFile {
                relative_key: rel,
                local_path: path,
                size_bytes,
                content_type,
                is_checksums,
                is_manifest,
            });
        }
    }
    Ok(())
}

/// Dedicated multi-threaded Tokio runtime for Admin Studio HTTP/S3 operations.
/// Works both inside Tauri and in standalone `cargo test` runs.
fn studio_runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .thread_name("seans-studio-http")
            .build()
            .expect("failed to build studio tokio runtime")
    })
}

/// Single process-wide persistent HTTP/1.1 keep-alive client shared across ALL upload sessions,
/// ALL episodes, and ALL presigned PUT requests.
///
/// Why `http1_only()` instead of HTTP/2 on `s3.buckets.ru`:
/// `s3.buckets.ru` negotiates ALPN `h2`, which collapses all concurrent PUT streams into a
/// single TCP connection where flow-control stalls on one large chunk block the other streams.
/// With `http1_only()` + `pool_max_idle_per_host(24)` + `tcp_nodelay(true)`, every active worker
/// gets its own persistent TLS connection without head-of-line blocking or per-request handshakes.
pub fn shared_http_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(180))
            .pool_idle_timeout(Duration::from_secs(180))
            .pool_max_idle_per_host(24)
            .tcp_nodelay(true)
            .http1_only()
            .user_agent("seans-studio/0.1")
            .build()
            .expect("failed to build shared reqwest client")
    })
}

#[allow(dead_code)]
pub fn studio_http_client(_max_concurrency: usize) -> reqwest::Client {
    shared_http_client().clone()
}

/// Shared keep-alive client handle passed across studio API/upload call sites.
#[derive(Clone)]
pub struct ApiClient {
    pub inner: reqwest::Client,
}

pub fn api_agent() -> ApiClient {
    ApiClient {
        inner: shared_http_client().clone(),
    }
}

fn normalize_base_url(base_url: &str) -> String {
    base_url.trim().trim_end_matches('/').to_string()
}

async fn parse_reqwest_error(err: reqwest::Error) -> (Option<u16>, String) {
    match err.status() {
        Some(code) => (Some(code.as_u16()), err.to_string()),
        None => (None, format!("Сетевая ошибка: {err}")),
    }
}

async fn extract_http_error(resp: reqwest::Response) -> (Option<u16>, String) {
    let code = resp.status().as_u16();
    let body = resp.text().await.unwrap_or_default();
    let msg = serde_json::from_str::<serde_json::Value>(&body)
        .ok()
        .and_then(|v| {
            v.get("detail")
                .and_then(|d| d.as_str().map(str::to_string))
                .or_else(|| v.get("message").and_then(|m| m.as_str().map(str::to_string)))
        })
        .unwrap_or_else(|| {
            if body.trim().is_empty() {
                format!("HTTP {code}")
            } else {
                body.chars().take(240).collect()
            }
        });
    (Some(code), msg)
}

async fn send_json_body(
    client: &reqwest::Client,
    url: &str,
    auth_token: &str,
    payload: &serde_json::Value,
) -> Result<String, String> {
    let resp = client
        .post(url)
        .header("Authorization", format!("Bearer {auth_token}"))
        .header("Content-Type", "application/json")
        .json(payload)
        .send()
        .await
        .map_err(|e| {
            let msg = format!("Сетевая ошибка: {e}");
            format!("HTTP 0 ({url}): {msg}")
        })?;

    if !resp.status().is_success() {
        let (code, msg) = extract_http_error(resp).await;
        return Err(format!("HTTP {} ({url}): {msg}", code.unwrap_or(0)));
    }
    resp.text()
        .await
        .map_err(|e| format!("Ошибка чтения ответа: {e}"))
}

/// Call `POST /api/admin/uploads/init` with Bearer JWT.
pub fn init_upload_session<T: Serialize>(
    agent: &ApiClient,
    base_url: &str,
    auth_token: &str,
    body: &T,
) -> Result<UploadInitResponse, String> {
    let url = format!("{}/api/admin/uploads/init", normalize_base_url(base_url));
    let payload = serde_json::to_value(body).map_err(|e| e.to_string())?;
    let text = studio_runtime()
        .block_on(send_json_body(&agent.inner, &url, auth_token, &payload))
        .map_err(|e| format!("uploads/init: {e}"))?;
    serde_json::from_str::<UploadInitResponse>(&text)
        .map_err(|e| format!("Некорректный ответ uploads/init: {e}"))
}

/// Call `POST /api/admin/uploads/{session_id}/presign` in batches of up to `PRESIGN_BATCH_SIZE` (400).
pub fn presign_files_batched(
    agent: &ApiClient,
    base_url: &str,
    auth_token: &str,
    session_id: &str,
    items: &[PresignRequestItem],
) -> Result<HashMap<String, PresignedSlot>, String> {
    validate_api_id(session_id, "session_id")?;
    let url = format!(
        "{}/api/admin/uploads/{}/presign",
        normalize_base_url(base_url),
        session_id
    );
    studio_runtime().block_on(async {
        let mut slots_map = HashMap::with_capacity(items.len());
        for chunk in items.chunks(PRESIGN_BATCH_SIZE) {
            let payload = serde_json::json!({ "items": chunk });
            let text = send_json_body(&agent.inner, &url, auth_token, &payload)
                .await
                .map_err(|e| format!("uploads/presign: {e}"))?;
            let parsed: PresignBatchResponse = serde_json::from_str(&text)
                .map_err(|e| format!("Некорректный ответ presign: {e}"))?;
            for slot in parsed.slots {
                let key = format!("{}::{}", slot.asset_id, slot.relative_key);
                slots_map.insert(key, slot);
            }
        }
        Ok(slots_map)
    })
}

/// Call `GET /api/admin/uploads/{session_id}/verify` for optional S3 HeadObject pre-verification.
pub fn verify_upload_session(
    agent: &ApiClient,
    base_url: &str,
    auth_token: &str,
    session_id: &str,
    asset_id: Option<&str>,
) -> Result<serde_json::Value, String> {
    validate_api_id(session_id, "session_id")?;
    let mut url = format!(
        "{}/api/admin/uploads/{}/verify",
        normalize_base_url(base_url),
        session_id
    );
    if let Some(aid) = asset_id {
        validate_api_id(aid, "asset_id")?;
        url.push_str(&format!("?asset_id={aid}"));
    }
    studio_runtime().block_on(async {
        let resp = match agent
            .inner
            .get(&url)
            .header("Authorization", format!("Bearer {auth_token}"))
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => return Err(format!("uploads/verify (0): {}", parse_reqwest_error(e).await.1)),
        };
        if !resp.status().is_success() {
            let (code, msg) = extract_http_error(resp).await;
            return Err(format!("uploads/verify ({}): {msg}", code.unwrap_or(0)));
        }
        let text = resp
            .text()
            .await
            .map_err(|e| format!("Ошибка чтения verify: {e}"))?;
        serde_json::from_str::<serde_json::Value>(&text)
            .map_err(|e| format!("Некорректный JSON verify: {e}"))
    })
}

/// Call `POST /api/admin/uploads/{session_id}/commit`.
pub fn commit_upload_session(
    agent: &ApiClient,
    base_url: &str,
    auth_token: &str,
    session_id: &str,
    publish: bool,
    episodes_payload: serde_json::Value,
) -> Result<CommitResponse, String> {
    validate_api_id(session_id, "session_id")?;
    let url = format!(
        "{}/api/admin/uploads/{}/commit",
        normalize_base_url(base_url),
        session_id
    );
    let payload = serde_json::json!({
        "publish": publish,
        "episodes": episodes_payload,
    });
    let text = studio_runtime()
        .block_on(send_json_body(&agent.inner, &url, auth_token, &payload))
        .map_err(|e| format!("uploads/commit: {e}"))?;
    serde_json::from_str::<CommitResponse>(&text)
        .map_err(|e| format!("Некорректный ответ commit: {e}"))
}

/// Call `DELETE /api/admin/uploads/{session_id}` on job cancellation.
pub fn abort_upload_session(
    agent: &ApiClient,
    base_url: &str,
    auth_token: &str,
    session_id: &str,
) -> Result<(), String> {
    validate_api_id(session_id, "session_id")?;
    let url = format!(
        "{}/api/admin/uploads/{}",
        normalize_base_url(base_url),
        session_id
    );
    studio_runtime().block_on(async {
        let resp = match agent
            .inner
            .delete(&url)
            .header("Authorization", format!("Bearer {auth_token}"))
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => return Err(format!("uploads/abort (0): {}", parse_reqwest_error(e).await.1)),
        };
        if !resp.status().is_success() {
            let (code, msg) = extract_http_error(resp).await;
            return Err(format!("uploads/abort ({}): {msg}", code.unwrap_or(0)));
        }
        Ok(())
    })
}

/// Query `GET /api/admin/media/{media_id}/assets` to detect episodes already compiled in S3.
pub fn fetch_existing_media_assets(
    base_url: &str,
    auth_token: &str,
    media_id: &str,
) -> Result<ExistingCheckResponse, String> {
    let mid = media_id.trim();
    validate_api_id(mid, "media_id")?;
    let url = format!(
        "{}/api/admin/media/{}/assets",
        normalize_base_url(base_url),
        mid
    );
    let agent = api_agent();
    let text = studio_runtime().block_on(async {
        let resp = match agent
            .inner
            .get(&url)
            .header("Authorization", format!("Bearer {}", auth_token.trim()))
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                return Err(format!(
                    "admin/media/assets (0): {}",
                    parse_reqwest_error(e).await.1
                ))
            }
        };
        if !resp.status().is_success() {
            let (code, msg) = extract_http_error(resp).await;
            return Err(format!("admin/media/assets ({}): {msg}", code.unwrap_or(0)));
        }
        resp.text()
            .await
            .map_err(|e| format!("Ошибка чтения assets: {e}"))
    })?;
    let root: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| format!("Некорректный JSON assets: {e}"))?;

    let mut out = Vec::new();
    if let Some(episodes) = root.get("episodes").and_then(|v| v.as_array()) {
        for ep in episodes {
            let ep_id = ep
                .get("episode_id")
                .or_else(|| ep.get("id"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let season = ep.get("season").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
            let episode = ep.get("episode").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
            if let Some(assets) = ep.get("assets").and_then(|v| v.as_array()) {
                for a in assets {
                    let status = a.get("status").and_then(|v| v.as_str()).unwrap_or("");
                    let is_active = a.get("is_active").and_then(|v| v.as_bool()).unwrap_or(true);
                    if status == "ready" && is_active {
                        out.push(ExistingAssetCheckItem {
                            episode_id: ep_id.clone(),
                            asset_id: a.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                            season,
                            episode,
                            quality: a.get("quality").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                            status: status.to_string(),
                            source: a.get("source").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                            total_size_bytes: a
                                .get("total_size_bytes")
                                .and_then(|v| v.as_u64())
                                .unwrap_or(0),
                        });
                    }
                }
            }
        }
    }

    Ok(ExistingCheckResponse {
        media_id: media_id.to_string(),
        assets: out,
    })
}

/// Classify whether an HTTP status / transport error should be retried vs stopped immediately.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryDecision {
    Success,
    Retryable,
    UrlExpired,
    Fatal,
}

pub fn classify_put_status(status: Option<u16>) -> RetryDecision {
    match status {
        Some(200..=299) => RetryDecision::Success,
        None => RetryDecision::Retryable, // network / timeout
        Some(403) => RetryDecision::UrlExpired,
        Some(408 | 429 | 500 | 502 | 503 | 504) => RetryDecision::Retryable,
        Some(_) => RetryDecision::Fatal,
    }
}

enum PutOutcome {
    Uploaded { elapsed: Duration, bytes: u64 },
    UrlExpired(String),
    Failed(String),
    Cancelled,
}

/// Throughput-driven AIMD adaptive concurrency controller for S3 uploads (slow-start + probing).
///
/// Starts conservatively (2 concurrent PUTs) and probes upward (+1 worker per healthy window)
/// as long as aggregate throughput does not degrade. Immediately backs down on timeouts, 429/503,
/// or throughput drops after adding a worker, with cooldown hysteresis to prevent oscillation.
struct ThroughputGateState {
    current_limit: usize,
    max_workers: usize,
    active: usize,
    /// Whether the last limit increase is currently being evaluated against `prev_window_bps`.
    probing_increase: bool,
    prev_window_bps: f64,
    window_bytes: u64,
    window_completed: u32,
    window_put_secs: f64,
    window_stalls: u32,
    window_started: Instant,
    cooldown_until: Instant,
}

impl ThroughputGateState {
    fn new(max_workers: usize) -> Self {
        let cap = max_workers.clamp(1, 12);
        let initial = cap.min(2);
        Self {
            current_limit: initial,
            max_workers: cap,
            active: 0,
            probing_increase: false,
            prev_window_bps: 0.0,
            window_bytes: 0,
            window_completed: 0,
            window_put_secs: 0.0,
            window_stalls: 0,
            window_started: Instant::now(),
            cooldown_until: Instant::now(),
        }
    }

    fn reset_window(&mut self, now: Instant) {
        self.window_bytes = 0;
        self.window_completed = 0;
        self.window_put_secs = 0.0;
        self.window_stalls = 0;
        self.window_started = now;
    }

    /// Evaluate a completed PUT against the current window; returns updated `current_limit`.
    fn record_success(&mut self, elapsed: Duration, bytes: u64, now: Instant) -> usize {
        let secs = elapsed.as_secs_f64().max(0.05);
        if elapsed >= Duration::from_secs(22) {
            self.record_stall(true, now);
            return self.current_limit;
        }
        self.window_bytes = self.window_bytes.saturating_add(bytes);
        self.window_completed += 1;
        self.window_put_secs += secs;

        let win_secs = now.saturating_duration_since(self.window_started).as_secs_f64();
        let ready_to_eval = self.window_completed >= 4 || (win_secs >= 6.0 && self.window_completed >= 2);
        if !ready_to_eval {
            return self.current_limit;
        }
        if now < self.cooldown_until {
            self.reset_window(now);
            return self.current_limit;
        }

        let cur_bps = self.window_bytes as f64 / win_secs.max(0.1);
        let avg_put_sec = self.window_put_secs / self.window_completed.max(1) as f64;

        // If individual PUTs became very slow (>14s avg), step down instead of adding load.
        if avg_put_sec >= 14.0 || self.window_stalls > 0 {
            self.record_stall(false, now);
            return self.current_limit;
        }

        if self.current_limit < self.max_workers {
            // If we just probed +1 worker and aggregate throughput dropped noticeably, roll back.
            if self.probing_increase && self.prev_window_bps > 0.0 && cur_bps < self.prev_window_bps * 0.78 {
                self.current_limit = self.current_limit.saturating_sub(1).max(1);
                self.probing_increase = false;
                self.prev_window_bps = cur_bps.max(self.prev_window_bps);
                self.cooldown_until = now + Duration::from_secs(15);
            } else {
                // Throughput held or improved -> probe +1 more worker!
                self.prev_window_bps = cur_bps;
                self.current_limit += 1;
                self.probing_increase = true;
            }
        } else {
            self.probing_increase = false;
            self.prev_window_bps = cur_bps;
        }

        self.reset_window(now);
        self.current_limit
    }

    fn record_stall(&mut self, severe: bool, now: Instant) -> usize {
        self.probing_increase = false;
        self.prev_window_bps = 0.0;
        self.window_stalls += 1;
        self.current_limit = if severe {
            (self.current_limit / 2).max(1)
        } else {
            self.current_limit.saturating_sub(1).max(1)
        };
        self.cooldown_until = now + Duration::from_secs(10);
        self.reset_window(now);
        self.current_limit
    }
}

struct ThroughputGate {
    state: Mutex<ThroughputGateState>,
    notify: tokio::sync::Notify,
}

impl ThroughputGate {
    fn new(max_workers: usize) -> Self {
        Self {
            state: Mutex::new(ThroughputGateState::new(max_workers)),
            notify: tokio::sync::Notify::new(),
        }
    }

    fn current_limit(&self) -> usize {
        self.state.lock().map(|s| s.current_limit).unwrap_or(1)
    }

    async fn acquire(&self, cancel: &AtomicBool) -> bool {
        loop {
            if cancel.load(Ordering::SeqCst) {
                return false;
            }
            let wait_needed = {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.active < st.current_limit {
                    st.active += 1;
                    false
                } else {
                    true
                }
            };
            if !wait_needed {
                return true;
            }
            tokio::select! {
                _ = self.notify.notified() => {}
                _ = tokio::time::sleep(Duration::from_millis(120)) => {}
            }
        }
    }

    fn release(&self) {
        if let Ok(mut st) = self.state.lock() {
            st.active = st.active.saturating_sub(1);
        }
        self.notify.notify_one();
    }

    fn record_success(&self, elapsed: Duration, bytes: u64) {
        let before = self.current_limit();
        let after = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.record_success(elapsed, bytes, Instant::now())
        };
        if after > before {
            for _ in 0..(after - before) {
                self.notify.notify_one();
            }
        }
    }

    fn record_stall(&self, severe: bool) {
        if let Ok(mut st) = self.state.lock() {
            st.record_stall(severe, Instant::now());
        }
    }
}

/// Upload a list of presigned files using the shared keep-alive `reqwest`/Tokio worker pool,
/// live byte-level progress reporting (monotonically without 0-drop on retries), and
/// throughput-driven AIMD adaptive concurrency scaling.
pub fn upload_presigned_batch<FUploaded, FProgress>(
    agent: &ApiClient,
    files: &[(LocalArtifactFile, PresignedSlot)],
    already_uploaded: &HashSet<String>,
    concurrency: usize,
    cancel: &Arc<AtomicBool>,
    on_file_uploaded: FUploaded,
    mut on_progress: FProgress,
) -> UploadBatchSummary
where
    FUploaded: FnMut(&str),
    FProgress: FnMut(usize, usize, u64, u64, f64),
{
    let mut on_stats = |done: usize, total: usize, up_b: u64, tot_b: u64, bps: f64, _workers: usize| {
        on_progress(done, total, up_b, tot_b, bps);
    };
    upload_presigned_batch_with_stats(
        agent,
        files,
        already_uploaded,
        concurrency,
        cancel,
        on_file_uploaded,
        &mut on_stats,
    )
}

/// Same as `upload_presigned_batch`, additionally reporting the live adaptive worker limit.
pub fn upload_presigned_batch_with_stats<FUploaded, FProgress>(
    _agent: &ApiClient,
    files: &[(LocalArtifactFile, PresignedSlot)],
    already_uploaded: &HashSet<String>,
    concurrency: usize,
    cancel: &Arc<AtomicBool>,
    mut on_file_uploaded: FUploaded,
    on_progress: &mut FProgress,
) -> UploadBatchSummary
where
    FUploaded: FnMut(&str),
    FProgress: FnMut(usize, usize, u64, u64, f64, usize),
{
    let total_files = files.len();
    let max_workers = concurrency.clamp(1, 12);
    let started = Instant::now();

    let mut queue_items = VecDeque::new();
    let mut skipped = 0usize;
    let mut initial_bytes = 0u64;

    for (local, slot) in files {
        if already_uploaded.contains(&local.relative_key) {
            skipped += 1;
            initial_bytes += local.size_bytes;
        } else {
            queue_items.push_back((local.clone(), slot.clone()));
        }
    }

    let total_bytes: u64 = files.iter().map(|(l, _)| l.size_bytes).sum();
    let to_upload_count = queue_items.len();
    let pool_workers = max_workers.min(to_upload_count.max(1));

    let queue = Arc::new(tokio::sync::Mutex::new(queue_items));
    let done_files = Arc::new(AtomicU64::new(skipped as u64));
    let done_bytes = Arc::new(AtomicU64::new(initial_bytes));
    // Monotonic high-water mark of bytes currently being transferred across active workers;
    // never visually collapses to zero on a single transient retry.
    let in_flight_bytes = Arc::new(AtomicU64::new(0));
    let expired_flag = Arc::new(AtomicBool::new(false));
    let failures: Arc<tokio::sync::Mutex<Vec<UploadFailure>>> =
        Arc::new(tokio::sync::Mutex::new(Vec::new()));
    let uploaded_keys: Arc<tokio::sync::Mutex<Vec<String>>> =
        Arc::new(tokio::sync::Mutex::new(Vec::new()));
    let newly_uploaded = Arc::new(AtomicU64::new(0));

    // Reuse the single process-wide persistent keep-alive client (never recreated per batch!).
    let client = shared_http_client().clone();
    let gate = Arc::new(ThroughputGate::new(pool_workers));

    studio_runtime().block_on(async {
        let mut set = tokio::task::JoinSet::new();
        for _ in 0..pool_workers {
            let queue = queue.clone();
            let cancel = cancel.clone();
            let expired_flag = expired_flag.clone();
            let failures = failures.clone();
            let uploaded_keys = uploaded_keys.clone();
            let done_files = done_files.clone();
            let done_bytes = done_bytes.clone();
            let in_flight_bytes = in_flight_bytes.clone();
            let newly_uploaded = newly_uploaded.clone();
            let client = client.clone();
            let gate = gate.clone();

            set.spawn(async move {
                loop {
                    if cancel.load(Ordering::SeqCst) || expired_flag.load(Ordering::SeqCst) {
                        break;
                    }
                    let next = {
                        let mut q = queue.lock().await;
                        q.pop_front()
                    };
                    let Some((local, slot)) = next else {
                        break;
                    };

                    if !gate.acquire(&cancel).await {
                        break;
                    }
                    if cancel.load(Ordering::SeqCst) || expired_flag.load(Ordering::SeqCst) {
                        gate.release();
                        break;
                    }

                    let outcome = put_file_with_retry(
                        &client,
                        &local,
                        &slot,
                        &cancel,
                        &in_flight_bytes,
                        &gate,
                    )
                    .await;
                    gate.release();

                    match outcome {
                        PutOutcome::Uploaded { elapsed, bytes } => {
                            gate.record_success(elapsed, bytes);
                            done_files.fetch_add(1, Ordering::Relaxed);
                            done_bytes.fetch_add(local.size_bytes, Ordering::Relaxed);
                            newly_uploaded.fetch_add(1, Ordering::Relaxed);
                            let mut keys = uploaded_keys.lock().await;
                            keys.push(local.relative_key);
                        }
                        PutOutcome::UrlExpired(msg) => {
                            expired_flag.store(true, Ordering::SeqCst);
                            let mut f = failures.lock().await;
                            f.push(UploadFailure {
                                relative_key: local.relative_key,
                                error: msg,
                                url_expired: true,
                            });
                        }
                        PutOutcome::Failed(msg) => {
                            let mut f = failures.lock().await;
                            f.push(UploadFailure {
                                relative_key: local.relative_key,
                                error: msg,
                                url_expired: false,
                            });
                        }
                        PutOutcome::Cancelled => break,
                    }
                }
            });
        }

        let mut last_report = Instant::now() - Duration::from_secs(1);
        let mut drained_keys = 0usize;
        loop {
            while set.try_join_next().is_some() {}
            let cur_files = done_files.load(Ordering::Relaxed) as usize;
            let cur_done_bytes = done_bytes.load(Ordering::Relaxed);
            let cur_in_flight = in_flight_bytes.load(Ordering::Relaxed);
            let cur_bytes = (cur_done_bytes + cur_in_flight).min(total_bytes.max(cur_done_bytes));
            let elapsed = started.elapsed().as_secs_f64().max(0.001);
            let transferred = cur_bytes.saturating_sub(initial_bytes);
            let speed = transferred as f64 / elapsed;
            let cur_workers = gate.current_limit();

            // Drain newly completed keys incrementally so checkpoint updates live during upload.
            let fresh_keys: Vec<String> = {
                let guard = uploaded_keys.lock().await;
                if guard.len() > drained_keys {
                    let slice = guard[drained_keys..].to_vec();
                    drained_keys = guard.len();
                    slice
                } else {
                    Vec::new()
                }
            };
            for k in &fresh_keys {
                on_file_uploaded(k);
            }

            if last_report.elapsed() >= Duration::from_millis(250) {
                on_progress(cur_files, total_files, cur_bytes, total_bytes, speed, cur_workers);
                last_report = Instant::now();
            }

            while set.try_join_next().is_some() {}
            if set.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });

    let final_files = done_files.load(Ordering::Relaxed) as usize;
    let final_bytes = done_bytes.load(Ordering::Relaxed);
    let final_newly = newly_uploaded.load(Ordering::Relaxed);
    let elapsed_sec = started.elapsed().as_secs_f64().max(0.001);
    let avg_bps = final_bytes.saturating_sub(initial_bytes) as f64 / elapsed_sec;
    on_progress(final_files, total_files, final_bytes, total_bytes, avg_bps, gate.current_limit());

    let failed = studio_runtime().block_on(async { failures.lock().await.clone() });
    let cancelled = cancel.load(Ordering::SeqCst);

    UploadBatchSummary {
        total_files,
        uploaded_files: final_newly as usize,
        skipped_files: skipped,
        uploaded_bytes: final_bytes,
        elapsed_sec,
        avg_bytes_per_sec: avg_bps,
        failed,
        cancelled,
    }
}

async fn put_file_with_retry(
    client: &reqwest::Client,
    local: &LocalArtifactFile,
    slot: &PresignedSlot,
    cancel: &AtomicBool,
    in_flight_bytes: &Arc<AtomicU64>,
    gate: &ThroughputGate,
) -> PutOutcome {
    let mut carried_in_flight = 0u64;
    for attempt in 0..=RETRY_DELAYS_MS.len() {
        if cancel.load(Ordering::SeqCst) {
            in_flight_bytes.fetch_sub(carried_in_flight, Ordering::Relaxed);
            return PutOutcome::Cancelled;
        }

        let attempt_started = Instant::now();
        let progress_added = Arc::new(AtomicU64::new(0));

        let req = client.put(&slot.put_url);
        let mut req = req;
        let mut has_ct = false;
        for (k, v) in &slot.headers {
            if k.eq_ignore_ascii_case("content-type") {
                has_ct = true;
            }
            req = req.header(k.as_str(), v.as_str());
        }
        if !has_ct {
            req = req.header("Content-Type", local.content_type.as_str());
        }

        // Smoothly ramp reported in-flight bytes while `.send().await` is on the wire
        // so large chunks (20-48 MiB) show live progress rather than frozen 0 until 200 OK.
        let target_wire = ((local.size_bytes as f64) * 0.90) as u64;
        let ticker_stop = Arc::new(AtomicBool::new(false));
        let ticker_handle = {
            let in_f = in_flight_bytes.clone();
            let added = progress_added.clone();
            let stop = ticker_stop.clone();
            tokio::spawn(async move {
                let mut reported = 0u64;
                while !stop.load(Ordering::Relaxed) && reported < target_wire {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    let step = ((target_wire / 30).max(16 * 1024)).min(target_wire - reported);
                    reported += step;
                    added.store(reported, Ordering::Relaxed);
                    in_f.fetch_add(step, Ordering::Relaxed);
                }
            })
        };

        let send_res = if local.size_bytes <= RAM_BUFFER_LIMIT_BYTES {
            match tokio::fs::read(&local.local_path).await {
                Ok(buf) => {
                    // `Bytes::from(buf)` gives hyper exact BodyLength::Known(N) -> exact Content-Length,
                    // zero chunked framing, and contiguous TLS writes.
                    req.body(Bytes::from(buf)).send().await
                }
                Err(e) => {
                    ticker_stop.store(true, Ordering::Relaxed);
                    let _ = ticker_handle.await;
                    let reported = progress_added.swap(0, Ordering::Relaxed);
                    in_flight_bytes.fetch_sub(reported, Ordering::Relaxed);
                    return PutOutcome::Failed(format!("Не удалось открыть файл: {e}"));
                }
            }
        } else {
            let file = match tokio::fs::File::open(&local.local_path).await {
                Ok(f) => f,
                Err(e) => {
                    ticker_stop.store(true, Ordering::Relaxed);
                    let _ = ticker_handle.await;
                    let reported = progress_added.swap(0, Ordering::Relaxed);
                    in_flight_bytes.fetch_sub(reported, Ordering::Relaxed);
                    return PutOutcome::Failed(format!("Не удалось открыть файл: {e}"));
                }
            };
            let in_flight_clone = in_flight_bytes.clone();
            let progress_clone = progress_added.clone();
            let stream_body = stream::unfold(
                (file, vec![0u8; STREAM_CHUNK_BYTES], in_flight_clone, progress_clone),
                |(mut f, mut buf, in_f, added)| async move {
                    match f.read(&mut buf).await {
                        Ok(0) => None,
                        Ok(n) => {
                            let chunk = Bytes::copy_from_slice(&buf[..n]);
                            in_f.fetch_add(n as u64, Ordering::Relaxed);
                            added.fetch_add(n as u64, Ordering::Relaxed);
                            Some((Ok::<Bytes, std::io::Error>(chunk), (f, buf, in_f, added)))
                        }
                        Err(e) => Some((Err(e), (f, buf, in_f, added))),
                    }
                },
            );
            req.header("Content-Length", local.size_bytes.to_string())
                .body(reqwest::Body::wrap_stream(stream_body))
                .send()
                .await
        };

        ticker_stop.store(true, Ordering::Relaxed);
        let _ = ticker_handle.await;

        let reported = progress_added.swap(0, Ordering::Relaxed);
        let total_reported = carried_in_flight + reported;
        let (status_opt, err_detail) = match send_res {
            Ok(resp) => {
                let code = resp.status().as_u16();
                if resp.status().is_success() {
                    let _ = resp.bytes().await;
                    in_flight_bytes.fetch_sub(total_reported, Ordering::Relaxed);
                    (Some(code), String::new())
                } else {
                    let text = redact_presigned_urls(&resp.text().await.unwrap_or_default());
                    (
                        Some(code),
                        format!("HTTP {code}: {}", text.chars().take(180).collect::<String>()),
                    )
                }
            }
            Err(e) => (None, format!("Transport: {e}")),
        };

        match classify_put_status(status_opt) {
            RetryDecision::Success => {
                return PutOutcome::Uploaded {
                    elapsed: attempt_started.elapsed(),
                    bytes: local.size_bytes,
                };
            }
            RetryDecision::UrlExpired => {
                in_flight_bytes.fetch_sub(total_reported, Ordering::Relaxed);
                return PutOutcome::UrlExpired(format!(
                    "Presigned PUT URL истёк (403) для {}",
                    local.relative_key
                ));
            }
            RetryDecision::Fatal => {
                in_flight_bytes.fetch_sub(total_reported, Ordering::Relaxed);
                return PutOutcome::Failed(err_detail);
            }
            RetryDecision::Retryable => {
                let severe = status_opt.is_none() || matches!(status_opt, Some(429 | 503 | 504));
                gate.record_stall(severe);
                if attempt >= RETRY_DELAYS_MS.len() {
                    in_flight_bytes.fetch_sub(total_reported, Ordering::Relaxed);
                    return PutOutcome::Failed(format!(
                        "{err_detail} (после {} попыток)",
                        attempt + 1
                    ));
                }
                let delay = Duration::from_millis(RETRY_DELAYS_MS[attempt]);
                let step = Duration::from_millis(100);
                let mut waited = Duration::ZERO;
                while waited < delay {
                    if cancel.load(Ordering::SeqCst) {
                        in_flight_bytes.fetch_sub(total_reported, Ordering::Relaxed);
                        return PutOutcome::Cancelled;
                    }
                    tokio::time::sleep(step.min(delay - waited)).await;
                    waited += step;
                }
                carried_in_flight = total_reported;
            }
        }
    }

    PutOutcome::Failed("Исчерпаны попытки загрузки".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_status_codes_for_backoff_and_403_stop() {
        assert_eq!(classify_put_status(Some(200)), RetryDecision::Success);
        assert_eq!(classify_put_status(Some(204)), RetryDecision::Success);
        assert_eq!(classify_put_status(Some(403)), RetryDecision::UrlExpired);
        assert_eq!(classify_put_status(Some(429)), RetryDecision::Retryable);
        assert_eq!(classify_put_status(Some(503)), RetryDecision::Retryable);
        assert_eq!(classify_put_status(Some(500)), RetryDecision::Retryable);
        assert_eq!(classify_put_status(None), RetryDecision::Retryable);
        assert_eq!(classify_put_status(Some(400)), RetryDecision::Fatal);
    }

    #[test]
    fn enforces_single_part_limit_and_manifest_last_ordering() {
        let tmp = std::env::temp_dir().join(format!("seans-up-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("v/240p")).unwrap();

        fs::write(tmp.join("manifest.json"), b"{}").unwrap();
        fs::write(tmp.join("checksums.sha256"), b"abc").unwrap();
        fs::write(tmp.join("master.m3u8"), b"#EXTM3U").unwrap();
        fs::write(tmp.join("v/240p/init.mp4"), b"init").unwrap();

        let ordered = collect_ordered_episode_files(&tmp).unwrap();
        let keys: Vec<&str> = ordered.iter().map(|f| f.relative_key.as_str()).collect();
        assert_eq!(keys[keys.len() - 2], "checksums.sha256");
        assert_eq!(keys[keys.len() - 1], "manifest.json");
        assert!(keys[..keys.len() - 2].contains(&"master.m3u8"));
        assert!(keys[..keys.len() - 2].contains(&"v/240p/init.mp4"));
        assert_eq!(content_type_for_key("v/240p/seg_00000.m4s"), "video/mp4");
        assert_eq!(content_type_for_key("master.m3u8"), "application/vnd.apple.mpegurl");
        assert_eq!(content_type_for_key("preview/thumbnails.vtt"), "text/vtt; charset=utf-8");
        assert_eq!(content_type_for_key("subs/fonts/NotoSans.ttf"), "font/ttf");
        assert_eq!(content_type_for_key("subs/fonts/NotoSans.otf"), "font/otf");
        assert_eq!(cache_control_for_key("manifest.json"), "no-store");

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn validates_api_ids_and_redacts_presigned_urls() {
        assert!(validate_api_id("11111111-2222-3333-4444-555555555555", "asset_id").is_ok());
        assert!(validate_api_id("local_dry-run", "job").is_ok());
        assert!(validate_api_id("../evil", "asset_id").is_err());
        assert!(validate_api_id("a?foo=1", "asset_id").is_err());
        assert!(validate_api_id("a/b", "asset_id").is_err());
        assert!(validate_api_id("", "asset_id").is_err());

        let leaked = "403 Forbidden for https://s3.buckets.ru/media/1/seg.m4s?X-Amz-Credential=AKIA&X-Amz-Signature=deadbeef&Expires=123";
        let clean = redact_presigned_urls(leaked);
        assert!(!clean.contains("deadbeef"));
        assert!(!clean.contains("AKIA"));
        assert!(clean.contains("https://s3.buckets.ru/media/1/seg.m4s?[REDACTED]"));
    }

    #[test]
    fn parallel_streaming_put_uploads_and_respects_checkpoint_skip() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let tmp = std::env::temp_dir().join(format!("seans-put-e2e-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let f1 = tmp.join("seg_00000.m4s");
        let f2 = tmp.join("seg_00001.m4s");
        fs::write(&f1, vec![0xAAu8; 4096]).unwrap();
        fs::write(&f2, vec![0xBBu8; 4096]).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = std::thread::spawn(move || {
            let mut conn_count = 0usize;
            let mut req_count = 0usize;
            listener.set_nonblocking(true).unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                if let Ok((mut stream, _)) = listener.accept() {
                    conn_count += 1;
                    stream.set_nonblocking(false).unwrap();
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    loop {
                        let mut buf = [0u8; 4096];
                        let mut req = Vec::new();
                        let mut header_end = None;
                        loop {
                            match stream.read(&mut buf) {
                                Ok(0) => break,
                                Ok(n) => {
                                    req.extend_from_slice(&buf[..n]);
                                    if let Some(pos) = req.windows(4).position(|w| w == b"\r\n\r\n") {
                                        header_end = Some(pos + 4);
                                        break;
                                    }
                                }
                                Err(_) => break,
                            }
                        }
                        let Some(hdr_end) = header_end else {
                            break;
                        };
                        let hdr_str = String::from_utf8_lossy(&req[..hdr_end]);
                        let content_len: usize = hdr_str
                            .lines()
                            .find_map(|l| {
                                let lower = l.to_ascii_lowercase();
                                lower
                                    .strip_prefix("content-length:")
                                    .and_then(|v| v.trim().parse::<usize>().ok())
                            })
                            .unwrap_or(0);
                        let mut body_read = req.len().saturating_sub(hdr_end);
                        while body_read < content_len {
                            match stream.read(&mut buf) {
                                Ok(0) => break,
                                Ok(n) => body_read += n,
                                Err(_) => break,
                            }
                        }
                        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: keep-alive\r\n\r\n");
                        req_count += 1;
                    }
                    if req_count >= 1 {
                        break;
                    }
                } else {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            (conn_count, req_count)
        });

        let agent = api_agent();
        let files = vec![
            (
                LocalArtifactFile {
                    relative_key: "v/240p/seg_00000.m4s".into(),
                    local_path: f1,
                    size_bytes: 4096,
                    content_type: "video/mp4".into(),
                    is_checksums: false,
                    is_manifest: false,
                },
                PresignedSlot {
                    asset_id: "a1".into(),
                    relative_key: "v/240p/seg_00000.m4s".into(),
                    s3_key: "media/m1/hls/a1/v/240p/seg_00000.m4s".into(),
                    put_url: format!("http://127.0.0.1:{port}/seg0"),
                    headers: HashMap::from([("Content-Type".into(), "video/mp4".into())]),
                },
            ),
            (
                LocalArtifactFile {
                    relative_key: "v/240p/seg_00001.m4s".into(),
                    local_path: f2,
                    size_bytes: 4096,
                    content_type: "video/mp4".into(),
                    is_checksums: false,
                    is_manifest: false,
                },
                PresignedSlot {
                    asset_id: "a1".into(),
                    relative_key: "v/240p/seg_00001.m4s".into(),
                    s3_key: "media/m1/hls/a1/v/240p/seg_00001.m4s".into(),
                    put_url: format!("http://127.0.0.1:{port}/seg1"),
                    headers: HashMap::from([("Content-Type".into(), "video/mp4".into())]),
                },
            ),
        ];

        let already = HashSet::from(["v/240p/seg_00000.m4s".to_string()]);
        let cancel = Arc::new(AtomicBool::new(false));
        let mut newly_uploaded = Vec::new();
        let summary = upload_presigned_batch(
            &agent,
            &files,
            &already,
            2,
            &cancel,
            |k| newly_uploaded.push(k.to_string()),
            |_, _, _, _, _| {},
        );

        let (_conns, hits) = server.join().unwrap();
        assert_eq!(hits, 1);
        assert_eq!(summary.skipped_files, 1);
        assert_eq!(summary.uploaded_files, 1);
        assert!(summary.failed.is_empty());
        assert!(!summary.cancelled);
        assert_eq!(newly_uploaded, vec!["v/240p/seg_00001.m4s".to_string()]);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn throughput_gate_scales_up_while_speed_improves_and_rolls_back_on_degradation() {
        let mut st = ThroughputGateState::new(8);
        let t0 = Instant::now();
        assert_eq!(st.current_limit, 2);

        // Window 1 at 2 workers: 4 x 10 MiB in 4s -> 10 MB/s => probe up to 3
        let t1 = t0 + Duration::from_secs(4);
        for _ in 0..4 {
            st.record_success(Duration::from_secs(1), 10 * 1024 * 1024, t1);
        }
        assert_eq!(st.current_limit, 3);

        // Window 2 at 3 workers: 4 x 15 MiB in 4s -> 15 MB/s (>= 10 MB/s) => probe up to 4
        let t2 = t1 + Duration::from_secs(4);
        for _ in 0..4 {
            st.record_success(Duration::from_secs(1), 15 * 1024 * 1024, t2);
        }
        assert_eq!(st.current_limit, 4);

        // Window 3 at 4 workers: throughput DROPS to 8 MB/s (< 78% of 15 MB/s) => roll back to 3!
        let t3 = t2 + Duration::from_secs(4);
        for _ in 0..4 {
            st.record_success(Duration::from_secs(1), 8 * 1024 * 1024, t3);
        }
        assert_eq!(st.current_limit, 3);

        // Severe stall halves the worker limit cleanly.
        let t4 = t3 + Duration::from_secs(20);
        assert_eq!(st.record_stall(true, t4), 1);
    }
}
