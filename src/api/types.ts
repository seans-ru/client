/**
 * Client-facing Seans API response shapes (M2).
 *
 * Field names mirror the JSON contract (snake_case). Worker/torrent-worker
 * endpoints are intentionally absent from this client.
 */

/** Ids arrive as number or string depending on the resource; keep as-is. */
export type ApiId = string | number;

export type UserResponse = {
  id: ApiId;
  email: string;
  display_name: string;
  can_invite: boolean;
  quota_bytes: number;
  /** Optional server-side usage; else client sums library total_size. */
  used_bytes?: number;
  created_at: string;
  /** Present on `GET /api/auth/me` (backend UserResponse). */
  is_admin?: boolean;
  /** Subscription plan code (`free` | `plus` | `pro`). */
  plan?: string;
  plan_expires_at?: string | null;
};

export type TokenResponse = {
  access_token: string;
  token_type: string;
  user: UserResponse;
};

export type MediaSearchResult = {
  id: ApiId;
  /** Kinopoisk id; null when unknown. */
  kp_id: number | null;
  title: string;
  /** Release year; null when unknown. */
  year: number | null;
  poster_url: string | null;
  kp_type: string;
  /** May arrive as number or numeric string. */
  rating_kp: number | null;
};

export type MediaDetail = MediaSearchResult & {
  original_title: string | null;
  overview: string | null;
  genres: string[];
  updated_at: string;
  /** May arrive as number or numeric string. */
  tmdb_id?: number;
  user_review?: ReviewResponse;
};

export type TorrentReleaseResponse = {
  id: ApiId;
  tracker: string;
  title: string;
  /** May arrive as number or numeric string. */
  size_bytes: number;
  seeders: number;
  leechers: number;
  quality: string | null;
  voiceover: string | null;
  magnet: string | null;
  /** Present when the API exposes release file lists for task creation. */
  file_paths?: string[];
};

export type TaskResponse = {
  id: ApiId;
  status: string;
  /** May arrive as number or numeric string. */
  reserved_bytes: number;
  /** May arrive as number or numeric string. */
  progress_pct: number;
  /** May arrive as number or numeric string. */
  speed_bps: number;
  stage: string | null;
  error?: string;
  created_at: string;
  /** Absent on `POST /api/tasks` create response (TaskResponse schema). */
  updated_at?: string;
};

/** `GET /api/tasks` / cancel — richer task with media/file join ids. */
export type TaskDetailResponse = TaskResponse & {
  media_id?: ApiId;
  task_file_id?: ApiId | null;
  updated_at?: string;
};

export type CatalogScope = "public" | "my_library" | "all";

/** Title row returned by `GET /api/catalog?scope=public|my_library|all`. */
export type CatalogItem = {
  /** Media item id (`POST /api/library/{id}`, `#/media/{id}`). */
  id: ApiId;
  /** Present when `in_library === true`; used for `DELETE /api/library/{id}`. */
  library_item_id?: ApiId | null;
  title: string;
  original_title?: string | null;
  year: number | null;
  poster_url: string | null;
  backdrop_url?: string | null;
  kp_type: string;
  rating_kp: number | null;
  in_library: boolean;
  hls_ready: boolean;
  max_quality: string | null;
  has_preview: boolean;
  available_episode_count: number;
  is_public?: boolean;
  source_id?: string | null;
  first_episode_id?: string | null;
};

/** `POST /api/library/{media_item_id}` response. */
export type LibraryAddResponse = {
  library_item_id: ApiId | null;
  media_item_id: ApiId;
  status: string;
};

/** `GET /api/catalog/resolve?episode_id=&asset_id=&task_file_id=` response. */
export type CatalogResolveResult = {
  media_id: ApiId;
  episode_id: string | null;
  asset_id: string | null;
  season: number | null;
  episode: number | null;
  legacy_task_file_id: ApiId | null;
};

export type HistoryResponse = {
  id: ApiId;
  /** Legacy task_file_id; nullable for native HLS catalog entries keyed by `episode_id`. */
  task_file_id: ApiId | null;
  /** Stable `media_episodes.id` for HLS catalog content. */
  episode_id?: string | null;
  /** Stable HLS asset/source id. */
  source_id?: string | null;
  season?: number | null;
  episode?: number | null;
  /** May arrive as number or numeric string. */
  position_sec: number;
  /** May arrive as number or numeric string. */
  duration_sec: number;
  completed: boolean;
  updated_at: string;
};

/** Media snippet attached to a history row (`GET /api/history` nested payload). */
export type HistoryMediaSnippet = {
  id: ApiId;
  title: string;
  poster_url: string | null;
};

/** File snippet attached to a history row (`GET /api/history` nested payload). */
export type HistoryFileSnippet = {
  id: ApiId;
  path: string;
  season?: number | null;
  episode?: number | null;
};

/**
 * `GET /api/history` item. The server returns a nested envelope
 * `{history, media, file, progress_pct}`; flat `HistoryResponse` rows are
 * also accepted. `PUT /api/history` still returns a plain `HistoryResponse`.
 */
export type HistoryListItem = HistoryResponse & {
  media?: HistoryMediaSnippet;
  file?: HistoryFileSnippet;
  /** Server-computed 0–100; falls back to position/duration when absent. */
  progress_pct?: number;
};

export type ReviewResponse = {
  id: ApiId;
  user_id: ApiId;
  media_item_id: ApiId;
  score: number;
  review: string | null;
  created_at: string;
  updated_at: string;
};

export type LibraryFile = {
  id: ApiId;
  path: string;
  /** May arrive as number or numeric string. */
  size_bytes: number;
  status: string;
  /** May arrive as number or numeric string. */
  season?: number;
  /** May arrive as number or numeric string. */
  episode?: number;
};

export type LibraryItem = {
  library_item: {
    id: ApiId;
    status: string;
    created_at: string;
  };
  media_item: {
    id: ApiId;
    title: string;
    poster_url: string | null;
    kp_type: string;
    year: number | null;
  };
  files: LibraryFile[];
  total_size: number;
  ready: boolean;
};

/** `GET /api/files/{task_file_id}/url` */
export type FileUrlResponse = {
  url: string;
  expires_in: number;
};

/** `POST /api/rooms` — created watch-party room (WS UI is M10). */
export type RoomCreateResponse = {
  id: ApiId;
  code: string;
  ws_url: string;
};

/** Room payload inside `GET /api/rooms/{code}` (`room` field). */
export type RoomInfo = {
  id: ApiId;
  code: string;
  ws_url: string;
  /** Library file played in the room (legacy); nullable when `episode_id` is used. */
  task_file_id?: ApiId;
  /** Stable `media_episodes.id` for HLS watch-parties. */
  episode_id?: string | null;
  /** Media id hint attached to the room. */
  media_id?: ApiId | null;
  season?: number | null;
  episode?: number | null;
  /** Current host user id, when the API exposes it before the first WS frame. */
  host_id?: ApiId;
};

/** Member row from `GET /api/rooms/{code}` (`members` field). */
export type RoomMemberResponse = {
  user_id: ApiId;
  /** Display name; optional on the REST list (WS frames carry it). */
  name?: string;
};

/** `GET /api/rooms/{code}` — join payload for deep links / room screen. */
export type RoomDetailResponse = {
  room: RoomInfo;
  members: RoomMemberResponse[];
};
