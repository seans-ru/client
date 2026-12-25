/**
 * Client-facing Seans API endpoints (M2 + M4 + M5 + M6).
 *
 * Contract-backed wrappers over `request<T>()`:
 *   GET  /api/auth/me
 *   POST /api/auth/invite-keys
 *   GET  /api/files/{task_file_id}/url
 *   GET  /api/search?q=
 *   GET  /api/catalog/chart?type=&limit=
 *   GET  /api/media/{id}
 *   GET  /api/media/{id}/releases?refresh=
 *   PUT  /api/media/{id}/review
 *   GET  /api/media/{id}/reviews
 *   GET  /api/library
 *   PUT  /api/history
 *   GET  /api/history?limit=   (nested {history,media,file,progress_pct})
 *   POST /api/tasks
 *   GET  /api/tasks?active=
 *   POST /api/tasks/{id}/cancel
 *   POST /api/rooms
 *   GET  /api/rooms/{code}
 *   GET  /api/media/{id}/playback
 *   GET  /api/media/{id}/episodes
 * Worker / torrent-worker endpoints are out of scope.
 */

import { normalizePlayback } from "./playback";
import type { PlaybackResponse } from "./playback";
import { request } from "./client";
import {
  normalizeCatalogList,
  normalizeCatalogResolve,
  normalizeFileUrl,
  normalizeHistory,
  normalizeHistoryList,
  normalizeHlsRefreshToken,
  normalizeLibraryAdd,
  normalizeLibraryList,
  normalizeMediaDetail,
  normalizeReview,
  normalizeReviewList,
  normalizeRoomCreate,
  normalizeRoomDetail,
  normalizeSearchResults,
  normalizeTask,
  normalizeTaskList,
  normalizeTorrentReleaseList,
  normalizeUser,
  toNumber,
  type HlsRefreshTokenResponse,
} from "./parsing";
import type {
  ApiId,
  CatalogItem,
  CatalogResolveResult,
  CatalogScope,
  FileUrlResponse,
  HistoryListItem,
  HistoryResponse,
  LibraryAddResponse,
  LibraryItem,
  MediaDetail,
  MediaSearchResult,
  ReviewResponse,
  RoomCreateResponse,
  RoomDetailResponse,
  TaskDetailResponse,
  TorrentReleaseResponse,
  UserResponse,
} from "./types";

/** GET /api/auth/me — hydrate the current user after login / on startup. */
export async function fetchMe(signal?: AbortSignal): Promise<UserResponse> {
  return normalizeUser(await request<unknown>("/api/auth/me", { signal }));
}

/** `POST /api/auth/invite-keys` — create an invite key (requires `can_invite`). */
export type InviteKeyResponse = {
  key: string;
  created_at: string;
};

export async function createInviteKey(
  signal?: AbortSignal,
): Promise<InviteKeyResponse> {
  const raw = await request<unknown>("/api/auth/invite-keys", {
    method: "POST",
    signal,
  });
  const r = (raw ?? {}) as Record<string, unknown>;
  return {
    key: typeof r.key === "string" ? r.key : "",
    created_at: typeof r.created_at === "string" ? r.created_at : "",
  };
}

/** GET /api/files/{task_file_id}/url — signed streaming URL. */
export async function fetchFileUrl(
  taskFileId: string | number,
  signal?: AbortSignal,
): Promise<FileUrlResponse> {
  const id = encodeURIComponent(String(taskFileId));
  return normalizeFileUrl(
    await request<unknown>(`/api/files/${id}/url`, { signal }),
  );
}

/** GET /api/search?q= — catalog search by title. */
export async function searchMedia(
  query: string,
  signal?: AbortSignal,
): Promise<MediaSearchResult[]> {
  return normalizeSearchResults(
    await request<unknown>("/api/search", { query: { q: query }, signal }),
  );
}

/**
 * GET /api/catalog/chart — chart shelf for the Home hero.
 * The Seans backend proxies Kinopoisk collections (e.g. POPULAR_SERIES).
 * Missing/empty payload is normal (no posters); callers must not block search.
 */
export async function fetchChart(
  options: {
    type?: "popular_series" | "popular_films" | string;
    limit?: number;
    signal?: AbortSignal;
  } = {},
): Promise<MediaSearchResult[]> {
  const limit = toNumber(options.limit);
  const clamped =
    limit === null ? 20 : Math.min(50, Math.max(1, Math.trunc(limit)));
  return normalizeSearchResults(
    await request<unknown>("/api/catalog/chart", {
      query: {
        type: options.type ?? "popular_series",
        limit: clamped,
      },
      signal: options.signal,
    }),
  );
}

/**
 * GET /api/catalog?scope=public|my_library|all — Common Catalog & personal
 * library shelf with HLS readiness, quality, preview badges, and `in_library`.
 */
export async function fetchCatalog(
  options: {
    scope?: CatalogScope;
    q?: string;
    kpType?: string | null;
    sort?: string;
    limit?: number;
    offset?: number;
    signal?: AbortSignal;
  } = {},
): Promise<CatalogItem[]> {
  const query: Record<string, string | number> = {
    scope: options.scope ?? "public",
  };
  const q = options.q?.trim();
  if (q) query.q = q;
  // Backend `GET /api/catalog` accepts `kp_type` only as `"movie" | "tv"` (422 otherwise).
  // Client-side-only filters like `"anime"` are filtered in `filterCatalogItems`.
  const rawKpType = options.kpType?.trim().toLowerCase();
  if (rawKpType && rawKpType !== "all") {
    if (rawKpType === "film" || rawKpType === "movie") query.kp_type = "movie";
    else if (rawKpType === "series" || rawKpType === "tv") query.kp_type = "tv";
  }
  if (options.sort) query.sort = options.sort;
  const limit = toNumber(options.limit);
  if (limit !== null) query.limit = Math.min(100, Math.max(1, Math.trunc(limit)));
  const offset = toNumber(options.offset);
  if (offset !== null && offset >= 0) query.offset = Math.trunc(offset);
  return normalizeCatalogList(
    await request<unknown>("/api/catalog", {
      query,
      signal: options.signal,
    }),
  );
}

/**
 * POST /api/library/{media_item_id} — idempotently add a public catalog title
 * to the caller's library without copying files or using personal S3 quota.
 */
export async function addToLibrary(
  mediaItemId: ApiId,
  signal?: AbortSignal,
): Promise<LibraryAddResponse> {
  const id = encodeURIComponent(String(mediaItemId));
  return normalizeLibraryAdd(
    await request<unknown>(`/api/library/${id}`, {
      method: "POST",
      signal,
    }),
  );
}

/**
 * GET /api/catalog/resolve?episode_id=&asset_id=&task_file_id= — resolve a
 * player route id to `{media_id, episode_id, asset_id, season, episode}`
 * without requiring `GET /api/library`.
 */
export async function resolveCatalogPlaybackTarget(
  params: {
    episodeId?: string | null;
    assetId?: string | null;
    taskFileId?: string | number | null;
  },
  signal?: AbortSignal,
): Promise<CatalogResolveResult> {
  const query: Record<string, string | number> = {};
  if (params.episodeId) query.episode_id = params.episodeId;
  if (params.assetId) query.asset_id = params.assetId;
  if (params.taskFileId !== undefined && params.taskFileId !== null && String(params.taskFileId) !== "") {
    query.task_file_id = String(params.taskFileId);
  }
  return normalizeCatalogResolve(
    await request<unknown>("/api/catalog/resolve", {
      query,
      signal,
    }),
  );
}

/**
 * DELETE /api/library/{library_item_id} — remove a library entry.
 * `deleteFiles` also drops stored file bytes when the backend supports it.
 */
export async function deleteLibraryItem(
  libraryItemId: ApiId,
  options: { deleteFiles?: boolean; signal?: AbortSignal } = {},
): Promise<void> {
  const id = encodeURIComponent(String(libraryItemId));
  await request<unknown>(`/api/library/${id}`, {
    method: "DELETE",
    query:
      options.deleteFiles === undefined
        ? undefined
        : { delete_files: options.deleteFiles ? "true" : "false" },
    signal: options.signal,
  });
}

/** GET /api/media/{id} — full media detail (includes optional user_review). */
export async function fetchMedia(
  mediaId: string | number,
  signal?: AbortSignal,
): Promise<MediaDetail> {
  const id = encodeURIComponent(String(mediaId));
  return normalizeMediaDetail(
    await request<unknown>(`/api/media/${id}`, { signal }),
  );
}

/** Payload for PUT /api/media/{id}/review. */
export type ReviewWriteBody = {
  score: number;
  review?: string;
};

/**
 * PUT /api/media/{id}/review — create or update the caller's review.
 * Score must be an integer in 1..10 (validated by callers; the API enforces it too).
 */
export async function submitMediaReview(
  mediaId: string | number,
  body: ReviewWriteBody,
  signal?: AbortSignal,
): Promise<ReviewResponse> {
  const id = encodeURIComponent(String(mediaId));
  return normalizeReview(
    await request<unknown>(`/api/media/${id}/review`, {
      method: "PUT",
      body,
      signal,
    }),
  );
}

/** GET /api/media/{id}/reviews — all reviews for a media item. */
export async function fetchMediaReviews(
  mediaId: string | number,
  signal?: AbortSignal,
): Promise<ReviewResponse[]> {
  const id = encodeURIComponent(String(mediaId));
  return normalizeReviewList(
    await request<unknown>(`/api/media/${id}/reviews`, { signal }),
  );
}

/**
 * GET /api/media/{id}/releases?refresh= — torrent releases for a media item.
 * Pass `refresh: true` to force a tracker re-scan on the server.
 */
export async function fetchMediaReleases(
  mediaId: string | number,
  options: { refresh?: boolean; signal?: AbortSignal } = {},
): Promise<TorrentReleaseResponse[]> {
  const id = encodeURIComponent(String(mediaId));
  return normalizeTorrentReleaseList(
    await request<unknown>(`/api/media/${id}/releases`, {
      query: options.refresh ? { refresh: true } : undefined,
      signal: options.signal,
    }),
  );
}

/** Payload for POST /api/tasks. */
export type TaskCreateBody = {
  torrent_release_id: ApiId;
  /** Paths of files to download; empty array = full-torrent selection. */
  file_paths: string[];
};

/**
 * POST /api/tasks — create a download/preparation task from a release.
 * `file_paths` empty array requests the full torrent (see taskHelpers).
 */
export async function createTask(
  body: TaskCreateBody,
  signal?: AbortSignal,
): Promise<TaskDetailResponse> {
  return normalizeTask(
    await request<unknown>("/api/tasks", { method: "POST", body, signal }),
  );
}

/**
 * GET /api/tasks?active= — list tasks.
 * `active: true` returns only non-terminal tasks (for polling).
 */
export async function fetchTasks(
  options: { active?: boolean; signal?: AbortSignal } = {},
): Promise<TaskDetailResponse[]> {
  return normalizeTaskList(
    await request<unknown>("/api/tasks", {
      query: options.active === undefined ? undefined : { active: options.active },
      signal: options.signal,
    }),
  );
}

/** POST /api/tasks/{id}/cancel — abort an in-flight task. */
export async function cancelTask(
  taskId: ApiId,
  signal?: AbortSignal,
): Promise<TaskDetailResponse> {
  const id = encodeURIComponent(String(taskId));
  return normalizeTask(
    await request<unknown>(`/api/tasks/${id}/cancel`, {
      method: "POST",
      signal,
    }),
  );
}

/**
 * GET /api/media/{id}/playback — progressive stream state + audio tracks.
 *
 * Series episode selection uses `?season=&episode=` (the seans API contract).
 * `stream` may be `null` before the first worker heartbeat — treat as waiting.
 *
 * Poll every 5–10 s while the file is incomplete (`usePlayback`).
 */
export async function fetchPlayback(
  mediaId: string | number,
  options: {
    episodeId?: string | null;
    assetId?: string | null;
    season?: number | null;
    episode?: number | null;
    signal?: AbortSignal;
  } = {},
): Promise<PlaybackResponse> {
  const id = encodeURIComponent(String(mediaId));
  const query: Record<string, string | number> = {};
  if (options.episodeId) {
    query.episode_id = options.episodeId;
  }
  if (options.assetId) {
    query.asset_id = options.assetId;
  }
  if (options.season != null && Number.isFinite(options.season)) {
    query.season = Math.trunc(options.season);
  }
  if (options.episode != null && Number.isFinite(options.episode)) {
    query.episode = Math.trunc(options.episode);
  }
  return normalizePlayback(
    await request<unknown>(`/api/media/${id}/playback`, {
      query: Object.keys(query).length > 0 ? query : undefined,
      signal: options.signal,
    }),
  );
}

/**
 * POST /api/media/{id}/hls/refresh-token?asset=&episode_id=&season=&episode= —
 * issue a fresh 4h `?st=` stream token when mpv reports HTTP 401/403.
 * Backend (`app/routers/hls.py`) reads `asset`, `episode_id`, `season`, `episode`
 * as query parameters (not a JSON body).
 */
export async function refreshHlsToken(
  mediaId: string | number,
  options: {
    assetId?: string | null;
    episodeId?: string | null;
    season?: number | null;
    episode?: number | null;
    signal?: AbortSignal;
  } = {},
): Promise<HlsRefreshTokenResponse> {
  const id = encodeURIComponent(String(mediaId));
  const query: Record<string, string | number> = {};
  if (options.assetId) query.asset = options.assetId;
  if (options.episodeId) query.episode_id = options.episodeId;
  if (options.season != null && Number.isFinite(options.season)) {
    query.season = Math.trunc(options.season);
  }
  if (options.episode != null && Number.isFinite(options.episode)) {
    query.episode = Math.trunc(options.episode);
  }
  return normalizeHlsRefreshToken(
    await request<unknown>(`/api/media/${id}/hls/refresh-token`, {
      method: "POST",
      query: Object.keys(query).length > 0 ? query : undefined,
      signal: options.signal,
    }),
  );
}

/** `GET /api/media/{id}/episodes` — series (or movie) episode list. */
export async function fetchMediaEpisodes(
  mediaId: string | number,
  options: { season?: number | null; signal?: AbortSignal } = {},
): Promise<{
  media_id: ApiId;
  title: string;
  kind: string;
  episodes: Array<{
    episode_id: string;
    season: number;
    episode: number;
    episode_end?: number | null;
    title?: string | null;
    audio_tracks?: unknown[];
    subtitle_tracks?: unknown[];
  }>;
}> {
  const id = encodeURIComponent(String(mediaId));
  const query =
    options.season != null && Number.isFinite(options.season)
      ? { season: Math.trunc(options.season) }
      : undefined;
  return request<never>(`/api/media/${id}/episodes`, {
    query,
    signal: options.signal,
  }) as Promise<{
    media_id: ApiId;
    title: string;
    kind: string;
    episodes: Array<{
      episode_id: string;
      season: number;
      episode: number;
      episode_end?: number | null;
      title?: string | null;
      audio_tracks?: unknown[];
      subtitle_tracks?: unknown[];
    }>;
  }>;
}

/** GET /api/library — saved media items with their prepared files. */
export async function fetchLibrary(
  signal?: AbortSignal,
): Promise<LibraryItem[]> {
  return normalizeLibraryList(
    await request<unknown>("/api/library", { signal }),
  );
}

/** Payload for PUT /api/history (camelCase call shape; sent as snake_case). */
export type HistoryWritePayload = {
  episodeId?: string | null;
  sourceId?: string | null;
  mediaId?: ApiId | null;
  taskFileId?: ApiId | null;
  positionSec: number;
  durationSec: number;
};

/**
 * PUT /api/history — upsert watch progress for an episode (`episode_id`) or
 * legacy library file (`task_file_id`). The server derives `completed`.
 */
export async function putHistory(
  payload: HistoryWritePayload,
  signal?: AbortSignal,
): Promise<HistoryResponse> {
  const body: Record<string, unknown> = {
    position_sec: payload.positionSec,
    duration_sec: payload.durationSec,
  };
  // Backend validator (`HistoryUpsertRequest`) requires EXACTLY ONE of
  // `episode_id` or `task_file_id` (sending both returns HTTP 422).
  if (payload.episodeId) {
    body.episode_id = payload.episodeId;
  } else if (
    payload.taskFileId !== undefined &&
    payload.taskFileId !== null &&
    payload.taskFileId !== ""
  ) {
    body.task_file_id = payload.taskFileId;
  }
  if (payload.sourceId) body.source_id = payload.sourceId;
  if (payload.mediaId !== undefined && payload.mediaId !== null && payload.mediaId !== "") {
    body.media_id = payload.mediaId;
  }
  return normalizeHistory(
    await request<unknown>("/api/history", {
      method: "PUT",
      body,
      signal,
    }),
  );
}

/**
 * GET /api/history?limit= — recent watch history (continue-watching).
 * The server returns nested rows `{history, media, file, progress_pct}`;
 * `normalizeHistoryList` also accepts flat `HistoryResponse` objects.
 */
export async function fetchHistory(
  options: { limit?: number; signal?: AbortSignal } = {},
): Promise<HistoryListItem[]> {
  const limit = toNumber(options.limit);
  const clamped =
    limit === null ? undefined : Math.min(200, Math.max(1, Math.trunc(limit)));
  return normalizeHistoryList(
    await request<unknown>("/api/history", {
      query: clamped === undefined ? undefined : { limit: clamped },
      signal: options.signal,
    }),
  );
}

export type CreateRoomTarget =
  | ApiId
  | {
      episodeId?: string | null;
      taskFileId?: ApiId | null;
      sourceId?: string | null;
    };

/**
 * POST /api/rooms — create a watch-party room for a ready episode (`episode_id`)
 * or legacy library file (`task_file_id`).
 */
export async function createRoom(
  target: CreateRoomTarget,
  signal?: AbortSignal,
): Promise<RoomCreateResponse> {
  const body: Record<string, unknown> = {};
  if (typeof target === "object" && target !== null) {
    // Backend validator (`CreateRoomRequest`) requires EXACTLY ONE of
    // `episode_id` or `task_file_id` (sending both returns HTTP 422).
    if (target.episodeId) {
      body.episode_id = target.episodeId;
    } else if (
      target.taskFileId !== undefined &&
      target.taskFileId !== null &&
      target.taskFileId !== ""
    ) {
      body.task_file_id = target.taskFileId;
    } else if (target.sourceId) {
      body.source_id = target.sourceId;
    }
  } else {
    body.task_file_id = target;
  }
  return normalizeRoomCreate(
    await request<unknown>("/api/rooms", {
      method: "POST",
      body,
      signal,
    }),
  );
}

/**
 * GET /api/rooms/{code} — room payload for join (deep link / room screen).
 * Returns `{room, members}`; `room.task_file_id` identifies the played file.
 */
export async function fetchRoom(
  code: string,
  signal?: AbortSignal,
): Promise<RoomDetailResponse> {
  const id = encodeURIComponent(code);
  return normalizeRoomDetail(
    await request<unknown>(`/api/rooms/${id}`, { signal }),
  );
}
