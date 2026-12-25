/**
 * Admin API endpoints (`/api/admin/media*` and `/api/admin/uploads/*`).
 *
 * Every endpoint requires `is_admin` on the server (returns 403 for non-admins).
 */

import { request } from "./client";
import { toNumber } from "./parsing";

export type AdminMediaItem = {
  id: string;
  kp_id: number | null;
  title: string;
  original_title: string | null;
  year: number | null;
  poster_url: string | null;
  backdrop_url: string | null;
  kp_type: string;
  rating_kp: number | null;
  is_public: boolean;
  episodes_count: number;
  assets_count: number;
  total_size_bytes: number;
  qualities: string[];
  updated_at: string;
};

export type AdminHlsAssetSummary = {
  id: string;
  episode_id: string;
  season: number;
  episode: number;
  source: string;
  release_name: string;
  quality: string;
  container_format: string;
  status: string;
  is_active: boolean;
  total_size_bytes: number;
  duration_ms: number | null;
  variants: string[];
  audio_tracks: string[];
  subtitle_tracks: string[];
  variant_details?: Array<Record<string, unknown>>;
  audio_track_details?: Array<Record<string, unknown>>;
  subtitle_track_details?: Array<Record<string, unknown>>;
  error: string | null;
  created_at: string;
};

export type AdminMediaAssetsResponse = {
  media_item_id: string;
  is_public: boolean;
  episodes: Array<{
    id: string;
    season: number;
    episode: number;
    episode_end: number | null;
    title: string | null;
    duration_ms: number | null;
    assets: AdminHlsAssetSummary[];
  }>;
};

export type AdminMediaCreateBody = {
  kp_type: "movie" | "tv" | string;
  title: string;
  kp_id?: number | null;
  tmdb_id?: number | null;
  original_title?: string | null;
  year?: number | null;
  poster_url?: string | null;
  backdrop_url?: string | null;
  overview?: string | null;
  rating_kp?: number | null;
  genres?: string[];
  is_public?: boolean;
};

export type AdminMediaPatchBody = {
  is_public?: boolean;
  title?: string;
  poster_url?: string | null;
  backdrop_url?: string | null;
  year?: number | null;
  overview?: string | null;
  rating_kp?: number | null;
  genres?: string[];
};

export type UploadInitEpisodeInput = {
  season: number;
  episode: number;
  episode_end?: number;
  title?: string;
  release_name?: string;
};

export type UploadInitRequest = {
  media_item_id: string;
  release_name: string;
  release_group?: string;
  container_format: "fmp4" | "ts";
  publish: boolean;
  replace_asset_id?: string | null;
  episodes: UploadInitEpisodeInput[];
};

export type UploadInitResponse = {
  session_id: string;
  media_item_id: string;
  status: string;
  expires_at: string;
  episodes: Array<{
    episode_id: string;
    asset_id: string;
    season: number;
    episode: number;
    s3_prefix: string;
  }>;
};

export type PresignItemRequest = {
  asset_id: string;
  relative_key: string;
  content_type: string;
  size_bytes: number;
};

export type PresignSlot = {
  asset_id: string;
  relative_key: string;
  s3_key: string;
  put_url: string;
  headers: Record<string, string>;
};

export type PresignBatchResponse = {
  session_id: string;
  expires_in: number;
  slots: PresignSlot[];
};

export type CommitAssetSummary = {
  episode_id: string;
  asset_id: string;
  quality: string;
  duration_ms: number;
  total_size_bytes: number;
  variants: string[];
  audio_tracks: string[];
  subtitle_tracks: string[];
};

export type CommitResponse = {
  session_id: string;
  status: string;
  published: boolean;
  media_item_id: string;
  assets: CommitAssetSummary[];
};

type RawRecord = Record<string, unknown>;

function asObj(value: unknown): RawRecord {
  return value !== null && typeof value === "object" ? (value as RawRecord) : {};
}

function asStr(value: unknown): string {
  return typeof value === "string" ? value : value == null ? "" : String(value);
}

function asStrOrNull(value: unknown): string | null {
  return typeof value === "string" ? value : null;
}

function asBool(value: unknown): boolean {
  return Boolean(value);
}

function asNum(value: unknown, fallback = 0): number {
  return toNumber(value) ?? fallback;
}

function asStrList(value: unknown): string[] {
  return Array.isArray(value) ? value.map((v) => asStr(v)).filter(Boolean) : [];
}

export function normalizeAdminMediaItem(raw: unknown): AdminMediaItem {
  const r = asObj(raw);
  return {
    id: asStr(r.id),
    kp_id: toNumber(r.kp_id),
    title: asStr(r.title),
    original_title: asStrOrNull(r.original_title),
    year: toNumber(r.year),
    poster_url: asStrOrNull(r.poster_url),
    backdrop_url: asStrOrNull(r.backdrop_url),
    kp_type: asStr(r.kp_type) || "film",
    rating_kp: toNumber(r.rating_kp),
    is_public: asBool(r.is_public),
    episodes_count: asNum(r.episodes_count),
    assets_count: asNum(r.assets_count),
    total_size_bytes: asNum(r.total_size_bytes),
    qualities: asStrList(r.qualities),
    updated_at: asStr(r.updated_at),
  };
}

export function normalizeAdminMediaList(raw: unknown): AdminMediaItem[] {
  if (Array.isArray(raw)) return raw.map(normalizeAdminMediaItem);
  const r = asObj(raw);
  if (Array.isArray(r.items)) return r.items.map(normalizeAdminMediaItem);
  return [];
}

function asNamedStrList(value: unknown, key: "name" | "slug"): string[] {
  if (!Array.isArray(value)) return [];
  return value
    .map((entry) => {
      if (typeof entry === "string") return entry.trim();
      const obj = asObj(entry);
      return asStr(obj[key] ?? obj.name ?? obj.slug).trim();
    })
    .filter(Boolean);
}

export function normalizeAdminMediaAssets(raw: unknown): AdminMediaAssetsResponse {
  const r = asObj(raw);
  const epsRaw = Array.isArray(r.episodes) ? r.episodes : [];
  return {
    media_item_id: asStr(r.media_item_id ?? r.media_id ?? r.id),
    is_public: asBool(r.is_public),
    episodes: epsRaw.map((epUnknown) => {
      const ep = asObj(epUnknown);
      const assetsRaw = Array.isArray(ep.assets) ? ep.assets : [];
      const epId = asStr(ep.episode_id ?? ep.id);
      return {
        id: epId,
        season: asNum(ep.season),
        episode: asNum(ep.episode),
        episode_end: toNumber(ep.episode_end),
        title: asStrOrNull(ep.title),
        duration_ms: toNumber(ep.duration_ms),
        assets: assetsRaw.map((aUnknown) => {
          const a = asObj(aUnknown);
          return {
            id: asStr(a.id ?? a.asset_id),
            episode_id: asStr(a.episode_id ?? epId),
            season: asNum(a.season, asNum(ep.season)),
            episode: asNum(a.episode, asNum(ep.episode)),
            source: asStr(a.source),
            release_name: asStr(a.release_name),
            quality: asStr(a.quality),
            container_format: asStr(a.container_format) || "fmp4",
            status: asStr(a.status),
            is_active: a.is_active === undefined ? true : asBool(a.is_active),
            total_size_bytes: asNum(a.total_size_bytes),
            duration_ms: toNumber(a.duration_ms),
            variants: asNamedStrList(a.variants ?? a.variant_details, "name"),
            audio_tracks: asNamedStrList(a.audio_tracks ?? a.audio_track_details, "slug"),
            subtitle_tracks: asNamedStrList(a.subtitle_tracks ?? a.subtitle_track_details, "slug"),
            ...(Array.isArray(a.variant_details)
              ? { variant_details: a.variant_details.map(asObj) }
              : {}),
            ...(Array.isArray(a.audio_track_details)
              ? { audio_track_details: a.audio_track_details.map(asObj) }
              : {}),
            ...(Array.isArray(a.subtitle_track_details)
              ? { subtitle_track_details: a.subtitle_track_details.map(asObj) }
              : {}),
            error: asStrOrNull(a.error),
            created_at: asStr(a.created_at ?? a.published_at),
          };
        }),
      };
    }),
  };
}

export async function listAdminMedia(
  options: {
    q?: string;
    is_public?: boolean;
    limit?: number;
    offset?: number;
    signal?: AbortSignal;
  } = {},
): Promise<AdminMediaItem[]> {
  const query: Record<string, string | number | boolean> = {};
  if (options.q && options.q.trim()) query.q = options.q.trim();
  if (options.is_public !== undefined) query.is_public = options.is_public;
  if (options.limit !== undefined) query.limit = options.limit;
  if (options.offset !== undefined) query.offset = options.offset;
  return normalizeAdminMediaList(
    await request<unknown>("/api/admin/media", {
      query: Object.keys(query).length > 0 ? query : undefined,
      signal: options.signal,
    }),
  );
}

export async function createAdminMedia(
  body: AdminMediaCreateBody,
  signal?: AbortSignal,
): Promise<AdminMediaItem> {
  return normalizeAdminMediaItem(
    await request<unknown>("/api/admin/media", {
      method: "POST",
      body,
      signal,
    }),
  );
}

export async function patchAdminMedia(
  mediaId: string,
  body: AdminMediaPatchBody,
  signal?: AbortSignal,
): Promise<AdminMediaItem> {
  const id = encodeURIComponent(mediaId);
  return normalizeAdminMediaItem(
    await request<unknown>(`/api/admin/media/${id}`, {
      method: "PATCH",
      body,
      signal,
    }),
  );
}

export async function listAdminMediaAssets(
  mediaId: string,
  signal?: AbortSignal,
): Promise<AdminMediaAssetsResponse> {
  const id = encodeURIComponent(mediaId);
  return normalizeAdminMediaAssets(
    await request<unknown>(`/api/admin/media/${id}/assets`, { signal }),
  );
}

export async function deleteAdminMediaAsset(
  mediaId: string,
  assetId: string,
  options: { force?: boolean; signal?: AbortSignal } = {},
): Promise<void> {
  const mid = encodeURIComponent(mediaId);
  const aid = encodeURIComponent(assetId);
  await request<unknown>(`/api/admin/media/${mid}/assets/${aid}`, {
    method: "DELETE",
    query: options.force ? { force: "true" } : undefined,
    signal: options.signal,
  });
}

export async function deleteAdminMediaEpisode(
  mediaId: string,
  episodeId: string,
  signal?: AbortSignal,
): Promise<void> {
  const mid = encodeURIComponent(mediaId);
  const eid = encodeURIComponent(episodeId);
  await request<unknown>(`/api/admin/media/${mid}/episodes/${eid}`, {
    method: "DELETE",
    signal,
  });
}

export async function initAdminUploadSession(
  body: UploadInitRequest,
  signal?: AbortSignal,
): Promise<UploadInitResponse> {
  return request<UploadInitResponse>("/api/admin/uploads/init", {
    method: "POST",
    body,
    signal,
  });
}

export async function presignAdminUploadBatch(
  sessionId: string,
  items: PresignItemRequest[],
  signal?: AbortSignal,
): Promise<PresignBatchResponse> {
  const sid = encodeURIComponent(sessionId);
  return request<PresignBatchResponse>(`/api/admin/uploads/${sid}/presign`, {
    method: "POST",
    body: { items },
    signal,
  });
}

export async function verifyAdminUploadSession(
  sessionId: string,
  options: { assetId?: string; signal?: AbortSignal } = {},
): Promise<{
  present_count: number;
  missing_keys: string[];
  size_mismatches: string[];
}> {
  const sid = encodeURIComponent(sessionId);
  return request(`/api/admin/uploads/${sid}/verify`, {
    method: "GET",
    query: options.assetId ? { asset_id: options.assetId } : undefined,
    signal: options.signal,
  });
}

export async function commitAdminUploadSession(
  sessionId: string,
  body: {
    publish: boolean;
    episodes: Array<{
      asset_id: string;
      manifest?: unknown;
      read_manifest_from_s3?: boolean;
    }>;
  },
  signal?: AbortSignal,
): Promise<CommitResponse> {
  const sid = encodeURIComponent(sessionId);
  return request<CommitResponse>(`/api/admin/uploads/${sid}/commit`, {
    method: "POST",
    body,
    signal,
  });
}

export async function abortAdminUploadSession(
  sessionId: string,
  signal?: AbortSignal,
): Promise<void> {
  const sid = encodeURIComponent(sessionId);
  await request<unknown>(`/api/admin/uploads/${sid}`, {
    method: "DELETE",
    signal,
  });
}
