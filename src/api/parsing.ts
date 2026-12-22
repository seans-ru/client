/**
 * Pure parsing/coercion helpers for API responses. No Tauri/DOM deps — unit-testable.
 *
 * Several numeric fields arrive as number OR numeric string from the API
 * (rating_kp, position_sec, duration_sec, size_bytes, speed_bps, reserved_bytes,
 * progress_pct, tmdb_id, season, episode); `toNumber` normalizes them.
 */

import { normalizePlaybackScrubPreview } from "./playback";
import type { PlaybackScrubPreview } from "./playback";
import type {
  CatalogItem,
  CatalogResolveResult,
  FileUrlResponse,
  HistoryListItem,
  HistoryResponse,
  LibraryAddResponse,
  LibraryFile,
  LibraryItem,
  MediaDetail,
  MediaSearchResult,
  ReviewResponse,
  RoomCreateResponse,
  RoomDetailResponse,
  RoomInfo,
  RoomMemberResponse,
  TaskDetailResponse,
  TaskResponse,
  TokenResponse,
  TorrentReleaseResponse,
  UserResponse,
} from "./types";

export type HlsRefreshTokenResponse = {
  master_url: string;
  asset_id: string | null;
  episode_id: string | null;
  expires_in: number;
  token_expires_in: number;
  scrub_preview?: PlaybackScrubPreview | null;
};

export function toNumber(value: unknown): number | null {
  if (typeof value === "number") {
    return Number.isFinite(value) ? value : null;
  }
  if (typeof value === "string") {
    const trimmed = value.trim();
    if (trimmed === "") return null;
    const n = Number(trimmed);
    return Number.isFinite(n) ? n : null;
  }
  return null;
}

type Raw = Record<string, unknown>;

function asRaw(value: unknown): Raw {
  return value !== null && typeof value === "object" ? (value as Raw) : {};
}

function str(value: unknown): string {
  return typeof value === "string" ? value : value == null ? "" : String(value);
}

function strOrNull(value: unknown): string | null {
  return typeof value === "string" ? value : null;
}

function num(value: unknown): number {
  return toNumber(value) ?? 0;
}

function optNum(value: unknown): number | undefined {
  const n = toNumber(value);
  return n === null ? undefined : n;
}

function bool(value: unknown): boolean {
  return Boolean(value);
}

function strList(value: unknown): string[] {
  return Array.isArray(value) ? value.map((v) => str(v)) : [];
}

function id(value: unknown): string | number {
  if (typeof value === "number" || typeof value === "string") return value;
  return 0;
}

export function normalizeUser(raw: unknown): UserResponse {
  const r = asRaw(raw);
  const used = toNumber(r.used_bytes);
  const user: UserResponse = {
    id: id(r.id),
    email: str(r.email),
    display_name: str(r.display_name),
    can_invite: bool(r.can_invite),
    quota_bytes: num(r.quota_bytes),
    ...(used === null ? {} : { used_bytes: used }),
    created_at: str(r.created_at),
  };
  if (typeof r.is_admin === "boolean") user.is_admin = r.is_admin;
  if (typeof r.plan === "string" && r.plan.length > 0) user.plan = r.plan;
  if (r.plan_expires_at !== undefined) {
    user.plan_expires_at =
      typeof r.plan_expires_at === "string" ? r.plan_expires_at : null;
  }
  return user;
}

export function normalizeToken(raw: unknown): TokenResponse {
  const r = asRaw(raw);
  return {
    access_token: str(r.access_token),
    token_type: str(r.token_type) || "bearer",
    user: normalizeUser(r.user),
  };
}

export function normalizeMediaSearchResult(raw: unknown): MediaSearchResult {
  const r = asRaw(raw);
  return {
    id: id(r.id),
    kp_id: toNumber(r.kp_id),
    title: str(r.title),
    year: toNumber(r.year),
    poster_url: strOrNull(r.poster_url),
    kp_type: str(r.kp_type),
    rating_kp: toNumber(r.rating_kp),
  };
}

/** Map a raw search payload (`GET /api/search`) to a typed list. */
export function normalizeSearchResults(raw: unknown): MediaSearchResult[] {
  return Array.isArray(raw) ? raw.map(normalizeMediaSearchResult) : [];
}

export function normalizeMediaDetail(raw: unknown): MediaDetail {
  const r = asRaw(raw);
  const base = normalizeMediaSearchResult(raw);
  const tmdbId = optNum(r.tmdb_id);
  const detail: MediaDetail = {
    ...base,
    original_title: strOrNull(r.original_title),
    overview: strOrNull(r.overview),
    genres: strList(r.genres),
    updated_at: str(r.updated_at),
  };
  if (tmdbId !== undefined) detail.tmdb_id = tmdbId;
  if (r.user_review !== undefined && r.user_review !== null) {
    detail.user_review = normalizeReview(r.user_review);
  }
  return detail;
}

export function normalizeTorrentRelease(
  raw: unknown,
): TorrentReleaseResponse {
  const r = asRaw(raw);
  const release: TorrentReleaseResponse = {
    id: id(r.id),
    tracker: str(r.tracker),
    title: str(r.title),
    size_bytes: num(r.size_bytes),
    seeders: num(r.seeders),
    leechers: num(r.leechers),
    quality: strOrNull(r.quality),
    voiceover: strOrNull(r.voiceover),
    magnet: strOrNull(r.magnet),
  };
  // Optional file list for task creation. Accept common field names and
  // both plain path strings and `{path}`-shaped entries.
  const rawPaths = Array.isArray(r.file_paths)
    ? r.file_paths
    : Array.isArray(r.file_list)
      ? r.file_list
      : Array.isArray(r.files)
        ? r.files
        : null;
  if (rawPaths) {
    release.file_paths = rawPaths.map((p) =>
      typeof p === "string" ? p : str(asRaw(p).path),
    );
  }
  return release;
}

export function normalizeTask(raw: unknown): TaskResponse {
  const r = asRaw(raw);
  const task: TaskResponse = {
    id: id(r.id),
    status: str(r.status),
    reserved_bytes: num(r.reserved_bytes),
    progress_pct: num(r.progress_pct),
    speed_bps: num(r.speed_bps),
    stage: strOrNull(r.stage),
    created_at: str(r.created_at),
  };
  const updatedAt = strOrNull(r.updated_at);
  if (updatedAt !== null && updatedAt.length > 0) task.updated_at = updatedAt;
  if (typeof r.error === "string") task.error = r.error;
  // TaskDetailResponse join fields (GET /api/tasks, cancel).
  const mediaId = r.media_id ?? r.media_item_id ?? r.mediaId;
  if (mediaId !== undefined && mediaId !== null) {
    (task as TaskDetailResponse).media_id = id(mediaId);
  }
  const taskFileId = r.task_file_id ?? r.file_id ?? r.taskFileId ?? r.fileId;
  if (taskFileId !== undefined && taskFileId !== null) {
    (task as TaskDetailResponse).task_file_id = id(taskFileId);
  }
  return task;
}

export function normalizeHistory(raw: unknown): HistoryResponse {
  const r = asRaw(raw);
  // Nested `GET /api/history` envelope: unwrap the `history` object.
  const source = r.history !== undefined && r.history !== null ? asRaw(r.history) : r;
  const rawFileId = source.task_file_id;
  const taskFileId =
    rawFileId !== undefined && rawFileId !== null && rawFileId !== ""
      ? id(rawFileId)
      : null;
  const entry: HistoryResponse = {
    id: id(source.id),
    task_file_id: taskFileId,
    position_sec: num(source.position_sec),
    duration_sec: num(source.duration_sec),
    completed: bool(source.completed),
    updated_at: str(source.updated_at),
  };
  const episodeId = strOrNull(source.episode_id);
  if (episodeId !== null && episodeId.length > 0) entry.episode_id = episodeId;
  const sourceId = strOrNull(source.source_id ?? source.asset_id);
  if (sourceId !== null && sourceId.length > 0) entry.source_id = sourceId;
  const season = optNum(source.season);
  if (season !== undefined) entry.season = season;
  const episode = optNum(source.episode);
  if (episode !== undefined) entry.episode = episode;
  return entry;
}

/** `GET /api/history` row: flat `HistoryResponse` or nested `{history, media, file, progress_pct}`. */
export function normalizeHistoryListItem(raw: unknown): HistoryListItem {
  const r = asRaw(raw);
  const entry: HistoryListItem = normalizeHistory(raw);
  const mediaRaw = r.media;
  if (mediaRaw !== undefined && mediaRaw !== null && typeof mediaRaw === "object") {
    const m = asRaw(mediaRaw);
    entry.media = {
      id: id(m.id),
      title: str(m.title),
      poster_url: strOrNull(m.poster_url),
    };
  }
  const fileRaw = r.file;
  if (fileRaw !== undefined && fileRaw !== null && typeof fileRaw === "object") {
    const f = asRaw(fileRaw);
    const fileSeason = optNum(f.season);
    const fileEpisode = optNum(f.episode);
    entry.file = {
      id: id(f.id),
      path: str(f.path),
      ...(fileSeason !== undefined ? { season: fileSeason } : {}),
      ...(fileEpisode !== undefined ? { episode: fileEpisode } : {}),
    };
    // Backend `GET /api/history` places season/episode on `file` (`HistoryFile`)
    // rather than top-level fields for legacy entries.
    if (entry.season === undefined && fileSeason !== undefined) {
      entry.season = fileSeason;
    }
    if (entry.episode === undefined && fileEpisode !== undefined) {
      entry.episode = fileEpisode;
    }
  }
  if (entry.season === undefined) {
    const season = optNum(r.season);
    if (season !== undefined) entry.season = season;
  }
  if (entry.episode === undefined) {
    const episode = optNum(r.episode);
    if (episode !== undefined) entry.episode = episode;
  }
  const pct = optNum(r.progress_pct);
  if (pct !== undefined) entry.progress_pct = pct;
  return entry;
}

/** Map a raw history payload (`GET /api/history`) to a typed list. */
export function normalizeHistoryList(raw: unknown): HistoryListItem[] {
  return Array.isArray(raw) ? raw.map(normalizeHistoryListItem) : [];
}

export function normalizeReview(raw: unknown): ReviewResponse {
  const r = asRaw(raw);
  return {
    id: id(r.id),
    user_id: id(r.user_id),
    media_item_id: id(r.media_item_id),
    score: num(r.score),
    review: strOrNull(r.review),
    created_at: str(r.created_at),
    updated_at: str(r.updated_at),
  };
}

/** Map a raw reviews payload (`GET /api/media/{id}/reviews`) to a typed list. */
export function normalizeReviewList(raw: unknown): ReviewResponse[] {
  return Array.isArray(raw) ? raw.map(normalizeReview) : [];
}

/** Map a raw releases payload (`GET /api/media/{id}/releases`) to a typed list. */
export function normalizeTorrentReleaseList(
  raw: unknown,
): TorrentReleaseResponse[] {
  return Array.isArray(raw) ? raw.map(normalizeTorrentRelease) : [];
}

/** Map a raw tasks payload (`GET /api/tasks`) to a typed list. */
export function normalizeTaskList(raw: unknown): TaskResponse[] {
  return Array.isArray(raw) ? raw.map(normalizeTask) : [];
}

export function normalizeLibraryFile(raw: unknown): LibraryFile {
  const r = asRaw(raw);
  const file: LibraryFile = {
    id: id(r.id),
    path: str(r.path),
    size_bytes: num(r.size_bytes),
    status: str(r.status),
  };
  const season = optNum(r.season);
  const episode = optNum(r.episode);
  if (season !== undefined) file.season = season;
  if (episode !== undefined) file.episode = episode;
  return file;
}

export function normalizeLibraryItem(raw: unknown): LibraryItem {
  const r = asRaw(raw);
  const libraryItem = asRaw(r.library_item);
  const mediaItem = asRaw(r.media_item);
  return {
    library_item: {
      id: id(libraryItem.id),
      status: str(libraryItem.status),
      created_at: str(libraryItem.created_at),
    },
    media_item: {
      id: id(mediaItem.id),
      title: str(mediaItem.title),
      poster_url: strOrNull(mediaItem.poster_url),
      kp_type: str(mediaItem.kp_type),
      year: toNumber(mediaItem.year),
    },
    files: Array.isArray(r.files) ? r.files.map(normalizeLibraryFile) : [],
    total_size: num(r.total_size),
    ready: bool(r.ready),
  };
}

/** Map a raw library payload (`GET /api/library`) to a typed list. */
export function normalizeLibraryList(raw: unknown): LibraryItem[] {
  return Array.isArray(raw) ? raw.map(normalizeLibraryItem) : [];
}

export function normalizeRoomCreate(raw: unknown): RoomCreateResponse {
  const r = asRaw(raw);
  return {
    id: id(r.id),
    code: str(r.code),
    ws_url: str(r.ws_url),
  };
}

export function normalizeRoomMember(raw: unknown): RoomMemberResponse {
  const r = asRaw(raw);
  const member: RoomMemberResponse = { user_id: id(r.user_id) };
  const name = strOrNull(r.name);
  if (name !== null && name.length > 0) member.name = name;
  return member;
}

export function normalizeRoomInfo(raw: unknown): RoomInfo {
  const r = asRaw(raw);
  const info: RoomInfo = {
    id: id(r.id),
    code: str(r.code),
    ws_url: str(r.ws_url),
  };
  // Guest join needs the library file. Accept the contract name plus common
  // aliases and nested `{ task_file: { id } }` / `{ file: { id } }` shapes.
  const nested =
    r.task_file ?? r.file ?? r.taskFile ?? (r.library_file as unknown);
  const nestedId =
    nested != null && typeof nested === "object"
      ? asRaw(nested).id ?? asRaw(nested).task_file_id
      : undefined;
  const fileRaw =
    r.task_file_id ??
    r.file_id ??
    r.taskFileId ??
    r.fileId ??
    r.library_file_id ??
    nestedId;
  if (fileRaw !== undefined && fileRaw !== null && fileRaw !== "") {
    info.task_file_id = id(fileRaw);
  }
  const episodeId = strOrNull(r.episode_id ?? r.episodeId);
  if (episodeId !== null && episodeId.length > 0) info.episode_id = episodeId;
  const mediaIdRaw = r.media_id ?? r.media_item_id ?? r.mediaId;
  if (mediaIdRaw !== undefined && mediaIdRaw !== null && mediaIdRaw !== "") {
    info.media_id = id(mediaIdRaw);
  }
  const season = optNum(r.season);
  if (season !== undefined) info.season = season;
  const episode = optNum(r.episode);
  if (episode !== undefined) info.episode = episode;
  const hostRaw = r.host_id ?? r.hostId ?? r.host_user_id ?? r.hostUserId;
  if (hostRaw !== undefined && hostRaw !== null) {
    info.host_id = id(hostRaw);
  }
  return info;
}

/** Map `GET /api/rooms/{code}` payload (`{room, members}`) to a typed shape. */
export function normalizeRoomDetail(raw: unknown): RoomDetailResponse {
  const r = asRaw(raw);
  // Tolerate a bare room object at the top level when `room` is absent.
  const roomRaw = r.room !== undefined && r.room !== null ? r.room : raw;
  const room = normalizeRoomInfo(roomRaw);
  // Some APIs put the file/episode/media ids on the envelope, not inside `room`.
  if (room.task_file_id == null) {
    const outer =
      r.task_file_id ?? r.file_id ?? r.taskFileId ?? r.fileId ?? r.library_file_id;
    if (outer !== undefined && outer !== null && outer !== "") {
      room.task_file_id = id(outer);
    }
  }
  if (room.episode_id == null) {
    const outerEp = strOrNull(r.episode_id ?? r.episodeId);
    if (outerEp !== null && outerEp.length > 0) room.episode_id = outerEp;
  }
  if (room.media_id == null) {
    const outerMedia = r.media_id ?? r.media_item_id ?? r.mediaId;
    if (outerMedia !== undefined && outerMedia !== null && outerMedia !== "") {
      room.media_id = id(outerMedia);
    }
  }
  if (room.season == null) {
    const s = optNum(r.season);
    if (s !== undefined) room.season = s;
  }
  if (room.episode == null) {
    const e = optNum(r.episode);
    if (e !== undefined) room.episode = e;
  }
  return {
    room,
    members: Array.isArray(r.members) ? r.members.map(normalizeRoomMember) : [],
  };
}

export function normalizeFileUrl(raw: unknown): FileUrlResponse {
  const r = asRaw(raw);
  return {
    url: str(r.url),
    expires_in: num(r.expires_in),
  };
}

/** Normalize one `GET /api/catalog` item. */
export function normalizeCatalogItem(raw: unknown): CatalogItem {
  const r = asRaw(raw);
  const media = r.media_item !== undefined && r.media_item !== null ? asRaw(r.media_item) : r;
  const item: CatalogItem = {
    id: id(r.id ?? r.media_id ?? media.id),
    title: str(r.title ?? media.title),
    year: toNumber(r.year ?? media.year),
    poster_url: strOrNull(r.poster_url ?? media.poster_url),
    kp_type: str(r.kp_type ?? media.kp_type) || "film",
    rating_kp: toNumber(r.rating_kp ?? media.rating_kp),
    in_library: bool(r.in_library),
    hls_ready: bool(r.hls_ready),
    max_quality: strOrNull(r.max_quality ?? r.quality),
    has_preview: bool(r.has_preview),
    available_episode_count: num(r.available_episode_count ?? r.episode_count),
  };
  const libItemId = r.library_item_id ?? asRaw(r.library_item).id;
  if (libItemId !== undefined && libItemId !== null && libItemId !== "") {
    item.library_item_id = id(libItemId);
  }
  const origTitle = strOrNull(r.original_title ?? media.original_title);
  if (origTitle !== null && origTitle.length > 0) item.original_title = origTitle;
  const backdrop = strOrNull(r.backdrop_url ?? media.backdrop_url);
  if (backdrop !== null && backdrop.length > 0) item.backdrop_url = backdrop;
  if (r.is_public !== undefined) item.is_public = bool(r.is_public);
  const sourceId = strOrNull(r.source_id ?? r.asset_id);
  if (sourceId !== null && sourceId.length > 0) item.source_id = sourceId;
  const firstEp = strOrNull(r.first_episode_id);
  if (firstEp !== null && firstEp.length > 0) item.first_episode_id = firstEp;
  return item;
}

/** Normalize `GET /api/catalog` list (accepts array or `{items|results}`). */
export function normalizeCatalogList(raw: unknown): CatalogItem[] {
  const container = asRaw(raw);
  const list = Array.isArray(raw)
    ? raw
    : Array.isArray(container.items)
      ? container.items
      : Array.isArray(container.results)
        ? container.results
        : [];
  return list.map(normalizeCatalogItem);
}

/** Normalize `GET /api/catalog/resolve` response. */
export function normalizeCatalogResolve(raw: unknown): CatalogResolveResult {
  const r = asRaw(raw);
  const rawMediaId = r.media_id ?? r.media_item_id;
  const rawLegacyFile = r.legacy_task_file_id ?? r.task_file_id;
  return {
    media_id: id(rawMediaId),
    episode_id: strOrNull(r.episode_id),
    asset_id: strOrNull(r.asset_id ?? r.source_id),
    season: toNumber(r.season),
    episode: toNumber(r.episode),
    legacy_task_file_id:
      rawLegacyFile !== undefined && rawLegacyFile !== null && rawLegacyFile !== ""
        ? id(rawLegacyFile)
        : null,
  };
}

/** Normalize `POST /api/library/{media_item_id}` response. */
export function normalizeLibraryAdd(raw: unknown): LibraryAddResponse {
  const r = asRaw(raw);
  const lib = asRaw(r.library_item);
  const media = asRaw(r.media_item);
  const libId = r.library_item_id ?? lib.id ?? r.id;
  const mediaId = r.media_item_id ?? r.media_id ?? media.id;
  return {
    library_item_id:
      libId !== undefined && libId !== null && libId !== "" ? id(libId) : null,
    media_item_id: id(mediaId),
    status: str(r.status ?? lib.status) || "ready",
  };
}

/** Normalize `POST /api/media/{id}/hls/refresh-token` response. */
export function normalizeHlsRefreshToken(raw: unknown): HlsRefreshTokenResponse {
  const r = asRaw(raw);
  const expiresIn = num(r.expires_in ?? r.token_expires_in);
  const result: HlsRefreshTokenResponse = {
    master_url: str(r.master_url ?? r.url),
    asset_id: strOrNull(r.asset_id),
    episode_id: strOrNull(r.episode_id),
    expires_in: expiresIn,
    token_expires_in: num(r.token_expires_in ?? r.expires_in),
  };
  const preview = normalizePlaybackScrubPreview(r.scrub_preview ?? r.scrubPreview);
  if (preview) result.scrub_preview = preview;
  return result;
}
