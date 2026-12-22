use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// Hard buckets.ru single-part PUT ceiling: keep every object strictly `< 120 MiB`.
pub const MAX_SINGLE_PART_BYTES: u64 = 120 * 1024 * 1024;
#[allow(dead_code)]
pub const DEFAULT_UPLOAD_CONCURRENCY: usize = 6;
pub const PRESIGN_BATCH_SIZE: usize = 250;

const RETRY_DELAYS_MS: &[u64] = &[500, 2_000, 8_000, 20_000];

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

#[derive(Debug, Clone, Serialize, Deserialize)]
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
/// 1. All media / subs / sprites / `index.m3u8` / `master.m3u8`
/// 2. `checksums.sha256`
/// 3. Strictly last: `manifest.json`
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
        a.is_manifest
            .cmp(&b.is_manifest)
            .then_with(|| a.is_checksums.cmp(&b.is_checksums))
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

pub fn api_agent() -> ureq::Agent {
    ureq::builder()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(90))
        .timeout_write(Duration::from_secs(120))
        .build()
}

fn normalize_base_url(base_url: &str) -> String {
    base_url.trim().trim_end_matches('/').to_string()
}

fn parse_ureq_error(err: ureq::Error) -> (Option<u16>, String) {
    match err {
        ureq::Error::Status(code, resp) => {
            let body = resp.into_string().unwrap_or_default();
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
        ureq::Error::Transport(t) => (None, format!("Сетевая ошибка: {t}")),
    }
}

fn send_json_body(agent: &ureq::Agent, url: &str, auth_token: &str, payload: &serde_json::Value) -> Result<String, String> {
    let raw = serde_json::to_string(payload).map_err(|e| format!("Ошибка сериализации JSON: {e}"))?;
    agent
        .post(url)
        .set("Authorization", &format!("Bearer {auth_token}"))
        .set("Content-Type", "application/json")
        .send_string(&raw)
        .map_err(|e| {
            let (code, msg) = parse_ureq_error(e);
            format!("HTTP {} ({url}): {msg}", code.unwrap_or(0))
        })?
        .into_string()
        .map_err(|e| format!("Ошибка чтения ответа: {e}"))
}

/// Call `POST /api/admin/uploads/init` with Bearer JWT.
pub fn init_upload_session<T: Serialize>(
    agent: &ureq::Agent,
    base_url: &str,
    auth_token: &str,
    body: &T,
) -> Result<UploadInitResponse, String> {
    let url = format!("{}/api/admin/uploads/init", normalize_base_url(base_url));
    let payload = serde_json::to_value(body).map_err(|e| e.to_string())?;
    let text = send_json_body(agent, &url, auth_token, &payload)
        .map_err(|e| format!("uploads/init: {e}"))?;
    serde_json::from_str::<UploadInitResponse>(&text)
        .map_err(|e| format!("Некорректный ответ uploads/init: {e}"))
}

/// Call `POST /api/admin/uploads/{session_id}/presign` in batches of up to `PRESIGN_BATCH_SIZE` (250).
pub fn presign_files_batched(
    agent: &ureq::Agent,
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
    let mut slots_map = HashMap::with_capacity(items.len());

    for chunk in items.chunks(PRESIGN_BATCH_SIZE) {
        let payload = serde_json::json!({ "items": chunk });
        let text = send_json_body(agent, &url, auth_token, &payload)
            .map_err(|e| format!("uploads/presign: {e}"))?;
        let parsed: PresignBatchResponse = serde_json::from_str(&text)
            .map_err(|e| format!("Некорректный ответ presign: {e}"))?;
        for slot in parsed.slots {
            let key = format!("{}::{}", slot.asset_id, slot.relative_key);
            slots_map.insert(key, slot);
        }
    }

    Ok(slots_map)
}

/// Call `GET /api/admin/uploads/{session_id}/verify` for optional S3 HeadObject pre-verification.
pub fn verify_upload_session(
    agent: &ureq::Agent,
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
    let text = agent
        .get(&url)
        .set("Authorization", &format!("Bearer {auth_token}"))
        .call()
        .map_err(|e| {
            let (code, msg) = parse_ureq_error(e);
            format!("uploads/verify ({}): {msg}", code.unwrap_or(0))
        })?
        .into_string()
        .map_err(|e| format!("Ошибка чтения verify: {e}"))?;
    serde_json::from_str::<serde_json::Value>(&text)
        .map_err(|e| format!("Некорректный JSON verify: {e}"))
}

/// Call `POST /api/admin/uploads/{session_id}/commit`.
pub fn commit_upload_session(
    agent: &ureq::Agent,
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
    let text = send_json_body(agent, &url, auth_token, &payload)
        .map_err(|e| format!("uploads/commit: {e}"))?;
    serde_json::from_str::<CommitResponse>(&text)
        .map_err(|e| format!("Некорректный ответ commit: {e}"))
}

/// Call `DELETE /api/admin/uploads/{session_id}` on job cancellation.
pub fn abort_upload_session(
    agent: &ureq::Agent,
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
    agent
        .delete(&url)
        .set("Authorization", &format!("Bearer {auth_token}"))
        .call()
        .map_err(|e| {
            let (code, msg) = parse_ureq_error(e);
            format!("uploads/abort ({}): {msg}", code.unwrap_or(0))
        })?;
    Ok(())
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
    let text = api_agent()
        .get(&url)
        .set("Authorization", &format!("Bearer {}", auth_token.trim()))
        .call()
        .map_err(|e| {
            let (code, msg) = parse_ureq_error(e);
            format!("admin/media/assets ({}): {msg}", code.unwrap_or(0))
        })?
        .into_string()
        .map_err(|e| format!("Ошибка чтения assets: {e}"))?;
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

/// Upload a list of presigned files using a parallel streaming `ureq` worker pool (1..=8 threads).
/// Streams directly from disk without buffering entire files into RAM.
pub fn upload_presigned_batch<FUploaded, FProgress>(
    agent: &ureq::Agent,
    files: &[(LocalArtifactFile, PresignedSlot)],
    already_uploaded: &HashSet<String>,
    concurrency: usize,
    cancel: &Arc<AtomicBool>,
    mut on_file_uploaded: FUploaded,
    mut on_progress: FProgress,
) -> UploadBatchSummary
where
    FUploaded: FnMut(&str),
    FProgress: FnMut(usize, usize, u64, u64, f64),
{
    let total_files = files.len();
    let workers = concurrency.clamp(1, 8);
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
    let queue = Arc::new(Mutex::new(queue_items));
    let done_files = Arc::new(AtomicU64::new(skipped as u64));
    let done_bytes = Arc::new(AtomicU64::new(initial_bytes));
    let expired_flag = Arc::new(AtomicBool::new(false));
    let failures: Arc<Mutex<Vec<UploadFailure>>> = Arc::new(Mutex::new(Vec::new()));
    let uploaded_keys: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

    let to_upload_count = queue.lock().map(|q| q.len()).unwrap_or(0);
    let pool_workers = workers.min(to_upload_count.max(1));

    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for _ in 0..pool_workers {
            let queue = queue.clone();
            let cancel = cancel.clone();
            let expired_flag = expired_flag.clone();
            let failures = failures.clone();
            let uploaded_keys = uploaded_keys.clone();
            let done_files = done_files.clone();
            let done_bytes = done_bytes.clone();
            let agent = agent.clone();

            handles.push(scope.spawn(move || {
                loop {
                    if cancel.load(Ordering::SeqCst) || expired_flag.load(Ordering::SeqCst) {
                        break;
                    }
                    let next = queue.lock().ok().and_then(|mut q| q.pop_front());
                    let Some((local, slot)) = next else {
                        break;
                    };

                    match put_file_with_retry(&agent, &local, &slot, &cancel) {
                        PutOutcome::Uploaded => {
                            done_files.fetch_add(1, Ordering::Relaxed);
                            done_bytes.fetch_add(local.size_bytes, Ordering::Relaxed);
                            if let Ok(mut g) = uploaded_keys.lock() {
                                g.push(local.relative_key);
                            }
                        }
                        PutOutcome::UrlExpired(msg) => {
                            expired_flag.store(true, Ordering::SeqCst);
                            if let Ok(mut f) = failures.lock() {
                                f.push(UploadFailure {
                                    relative_key: local.relative_key,
                                    error: msg,
                                    url_expired: true,
                                });
                            }
                        }
                        PutOutcome::Failed(msg) => {
                            if let Ok(mut f) = failures.lock() {
                                f.push(UploadFailure {
                                    relative_key: local.relative_key,
                                    error: msg,
                                    url_expired: false,
                                });
                            }
                        }
                        PutOutcome::Cancelled => break,
                    }
                }
            }));
        }

        let mut last_report = Instant::now() - Duration::from_secs(1);
        loop {
            let cur_files = done_files.load(Ordering::Relaxed) as usize;
            let cur_bytes = done_bytes.load(Ordering::Relaxed);
            let elapsed = started.elapsed().as_secs_f64().max(0.001);
            let speed = cur_bytes.saturating_sub(initial_bytes) as f64 / elapsed;

            if last_report.elapsed() >= Duration::from_millis(250) {
                on_progress(cur_files, total_files, cur_bytes, total_bytes, speed);
                last_report = Instant::now();
            }

            let finished = handles.iter().all(|h| h.is_finished());
            if finished {
                for h in handles {
                    let _ = h.join();
                }
                break;
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    });

    // Persist every newly uploaded key to checkpoint
    if let Ok(keys) = uploaded_keys.lock() {
        for k in keys.iter() {
            on_file_uploaded(k);
        }
    }

    let final_files = done_files.load(Ordering::Relaxed) as usize;
    let final_bytes = done_bytes.load(Ordering::Relaxed);
    let elapsed_sec = started.elapsed().as_secs_f64().max(0.001);
    let avg_bps = final_bytes.saturating_sub(initial_bytes) as f64 / elapsed_sec;
    on_progress(final_files, total_files, final_bytes, total_bytes, avg_bps);

    let failed = failures.lock().map(|g| g.clone()).unwrap_or_default();
    let cancelled = cancel.load(Ordering::SeqCst);

    UploadBatchSummary {
        total_files,
        uploaded_files: final_files.saturating_sub(skipped),
        skipped_files: skipped,
        uploaded_bytes: final_bytes,
        elapsed_sec,
        avg_bytes_per_sec: avg_bps,
        failed,
        cancelled,
    }
}

enum PutOutcome {
    Uploaded,
    UrlExpired(String),
    Failed(String),
    Cancelled,
}

fn put_file_with_retry(
    agent: &ureq::Agent,
    local: &LocalArtifactFile,
    slot: &PresignedSlot,
    cancel: &AtomicBool,
) -> PutOutcome {
    for attempt in 0..=RETRY_DELAYS_MS.len() {
        if cancel.load(Ordering::SeqCst) {
            return PutOutcome::Cancelled;
        }

        let file = match File::open(&local.local_path) {
            Ok(f) => f,
            Err(e) => return PutOutcome::Failed(format!("Не удалось открыть файл: {e}")),
        };

        let mut req = agent.put(&slot.put_url);
        // Apply required headers returned by backend (Content-Type, Cache-Control, x-amz-*).
        let mut has_ct = false;
        for (k, v) in &slot.headers {
            if k.eq_ignore_ascii_case("content-type") {
                has_ct = true;
            }
            req = req.set(k, v);
        }
        if !has_ct {
            req = req.set("Content-Type", &local.content_type);
        }
        req = req.set("Content-Length", &local.size_bytes.to_string());

        let result = req.send(file);
        let (status_opt, err_detail) = match result {
            Ok(_) => (Some(200u16), String::new()),
            Err(ureq::Error::Status(code, resp)) => {
                let text = redact_presigned_urls(&resp.into_string().unwrap_or_default());
                (Some(code), format!("HTTP {code}: {}", text.chars().take(180).collect::<String>()))
            }
            Err(ureq::Error::Transport(t)) => (None, format!("Transport: {t}")),
        };

        match classify_put_status(status_opt) {
            RetryDecision::Success => return PutOutcome::Uploaded,
            RetryDecision::UrlExpired => {
                return PutOutcome::UrlExpired(format!(
                    "Presigned PUT URL истёк (403) для {}",
                    local.relative_key
                ));
            }
            RetryDecision::Fatal => return PutOutcome::Failed(err_detail),
            RetryDecision::Retryable => {
                if attempt >= RETRY_DELAYS_MS.len() {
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
                        return PutOutcome::Cancelled;
                    }
                    std::thread::sleep(step.min(delay - waited));
                    waited += step;
                }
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
        assert_eq!(
            keys,
            vec!["master.m3u8", "v/240p/init.mp4", "checksums.sha256", "manifest.json"]
        );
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
            let mut hits = 0usize;
            listener.set_nonblocking(true).unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline && hits < 1 {
                if let Ok((mut stream, _)) = listener.accept() {
                    stream.set_nonblocking(false).unwrap();
                    let mut buf = [0u8; 4096];
                    let mut req = Vec::new();
                    loop {
                        let n = stream.read(&mut buf).unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        req.extend_from_slice(&buf[..n]);
                        if req.len() >= 4096 && req.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    hits += 1;
                } else {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            hits
        });

        let agent = ureq::builder().timeout_read(Duration::from_secs(5)).build();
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

        // Pretend seg_00000 is already uploaded in checkpoint -> only seg_00001 should hit the server!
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

        let hits = server.join().unwrap();
        assert_eq!(hits, 1);
        assert_eq!(summary.skipped_files, 1);
        assert_eq!(summary.uploaded_files, 1);
        assert!(summary.failed.is_empty());
        assert!(!summary.cancelled);
        assert_eq!(newly_uploaded, vec!["v/240p/seg_00001.m4s".to_string()]);

        let _ = fs::remove_dir_all(&tmp);
    }
}
