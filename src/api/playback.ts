/**
 * `GET /api/media/{id}/playback` contract (progressive download + multi-audio).
 *
 * Field names mirror the JSON contract (snake_case). Numeric fields may arrive
 * as number or numeric string — `toNumber` normalizes them.
 *
 * The stream block is the source of truth for seek limits while the file is
 * still downloading: never seek past `max_seekable_bytes` even if more segments
 * become available before the next poll.
 */

import { toNumber } from "./parsing";
import type { ApiId } from "./types";

/** Container hint from the playback payload (`video.container`). */
export type PlaybackContainer = "mkv" | "mp4" | "webm" | "avi" | "mov" | string;

/** `video` block — primary video file for the current playable unit. */
export type PlaybackVideo = {
  size_bytes: number;
  container: PlaybackContainer;
  /** Task/library file id of this video (`video.task_file_id` in the API). */
  task_file_id?: string;
  /** Optional full-file URL — only present when `stream.complete`. */
  url?: string;
  /** Known duration; when absent the demuxer must probe the container. */
  duration_ms?: number;
  /** True when a playable video track exists (episode gate). */
  primary?: boolean;
};

/**
 * Voiceover flags from `audio_tracks[].flags`. Order in the label helper is
 * priority, not this list order.
 */
export type PlaybackAudioFlag =
  | "dub"
  | "voice"
  | "studio_dub"
  | "one_voice"
  | "original"
  | "dual_audio"
  | (string & {});

export type PlaybackTrackFormat = "ass" | "ssa" | "srt" | "vtt" | "sup" | (string & {});

export type PlaybackAudioTrack = {
  id: ApiId;
  /** BCP-47-ish language tag (`ru`, `en`, …). */
  language: string;
  flags: PlaybackAudioFlag[];
  /** `true` — track lives in the container; `false` — external file (ac3/m4a). */
  embedded: boolean;
  /** Backend-composed label (falls back to flag-based helper). */
  label?: string;
  /** Optional studio / human title (`Лучезарный`, `Кириллица`, …). */
  title?: string;
  /** Direct URL for external (non-embedded) tracks. */
  url?: string;
  /** Container track index when `embedded` (used to switch inside mpv). */
  track_index?: number;
  /** Explicit mpv track id hint when known from the backend manifest. */
  mpv_track_id?: number;
  /** HLS `#EXT-X-MEDIA` track id / slug. */
  hls_track_id?: string;
  /** External file format (`ac3`, `m4a`, `aac`, …). */
  format?: PlaybackTrackFormat;
  /** Library file id for external tracks. */
  task_file_id?: string;
};

export type PlaybackSubtitleTrack = {
  id: ApiId;
  language: string;
  embedded: boolean;
  title?: string;
  /** Backend-composed display label (`Русские (полные)`). */
  label?: string;
  url?: string;
  track_index?: number;
  mpv_track_id?: number;
  hls_track_id?: string;
  format?: PlaybackTrackFormat;
  is_forced?: boolean;
};

export type PlaybackHlsVariant = {
  id: string;
  label: string;
  width: number;
  height: number;
  bandwidth: number;
  codecs?: string;
  default?: boolean;
};

export type PlaybackScrubAtlas = {
  index: number;
  url: string;
};

export type PlaybackScrubPreview = {
  version: number;
  tile_width: number;
  tile_height: number;
  cols: number;
  rows: number;
  interval_sec: number;
  count: number;
  atlases: PlaybackScrubAtlas[];
  vtt_url?: string;
  poster_url?: string;
};

export type PlaybackHls = {
  asset_id: string;
  master_url: string;
  format: "hls";
  token_expires_in?: number;
  variants: PlaybackHlsVariant[];
};

/** One downloadable byte slice of the virtual file (S3 object). */
export type PlaybackSegment = {
  index: number;
  start: number;
  end: number;
  url: string;
  available: boolean;
};

/**
 * `stream` block — progressive download state.
 * `max_seekable_bytes` is the contiguous seekable prefix (source of truth).
 * `percent_downloaded` can exceed `percent_seekable` on non-sequential download.
 */
export type PlaybackStream = {
  ready: boolean;
  complete: boolean;
  max_seekable_bytes: number;
  percent_downloaded: number;
  percent_seekable: number;
  segment_size: number;
  /** Virtual file size (mirrors `video.size_bytes`). */
  size_bytes?: number;
  segments: PlaybackSegment[];
  /** Optional index.json URL for polling without the full playback payload. */
  index_url?: string;
};

/** Series episode row (`catalog.groups[].episodes[]` or flat `files[]`). */
export type PlaybackEpisode = {
  id: ApiId;
  season: number;
  episode: number;
  /** Multi-episode packs (`episode_end > episode`). 0 / missing = single. */
  episode_end?: number;
  title?: string;
  still_url?: string | null;
  duration_ms?: number | null;
  source_id?: string;
  /** True when HLS assets exist for this episode. */
  has_hls?: boolean;
  /** False while the primary video is not yet prepared — hide/disable Play. */
  has_primary_video: boolean;
  /** Per-episode audio override (falls back to top-level `audio_tracks`). */
  audio_tracks?: PlaybackAudioTrack[];
  /** Optional per-episode stream snapshot for the picker badges. */
  stream?: PlaybackStream;
};

export type PlaybackSeasonGroup = {
  season: number;
  episodes: PlaybackEpisode[];
};

/** Optional series catalog; movies omit this block. */
export type PlaybackCatalog = {
  kind: "movie" | "series";
  groups?: PlaybackSeasonGroup[];
  /** Flat episode list alternative to `groups`. */
  files?: PlaybackEpisode[];
};

/** Full `GET /api/media/{id}/playback` response (seans API shape). */
export type PlaybackResponse = {
  media_id: ApiId;
  /** Stable HLS asset/source id (`asset_id` / `source_id`). */
  source_id?: string;
  /** Stable HLS asset id for token refresh. */
  asset_id?: string | null;
  /** Delivery mode reported by the API (`"hls"` | `"legacy"`). */
  mode?: "hls" | "legacy";
  /** Task / library file id of the current playable unit (`video.task_file_id`). */
  file_id: ApiId;
  /** Series episode id (backend `episode_id`). */
  episode_id?: string | null;
  title?: string;
  /** `movie` | `series` (backend `kind`). */
  kind?: string;
  season?: number;
  episode?: number;
  episode_end?: number | null;
  duration_ms?: number | null;
  video: PlaybackVideo;
  hls?: PlaybackHls | null;
  scrub_preview?: PlaybackScrubPreview | null;
  audio_tracks: PlaybackAudioTrack[];
  subtitle_tracks: PlaybackSubtitleTrack[];
  /**
   * Progressive stream state. `null` when the worker has not reported a
   * heartbeat.stream yet — treat as waiting, never fall back to the final
   * object URL (it does not exist until `complete`).
   */
  stream: PlaybackStream | null;
  catalog?: PlaybackCatalog;
};

/* --------------------------------------------------------------- raw parse */

type Raw = Record<string, unknown>;

function asRaw(value: unknown): Raw {
  return value !== null && typeof value === "object" ? (value as Raw) : {};
}

function str(value: unknown): string {
  return typeof value === "string" ? value : value == null ? "" : String(value);
}

function strOrNull(value: unknown): string | undefined {
  return typeof value === "string" && value.length > 0 ? value : undefined;
}

function num(value: unknown): number {
  return toNumber(value) ?? 0;
}

function optNum(value: unknown): number | undefined {
  const n = toNumber(value);
  return n === undefined || n === null ? undefined : n;
}

/**
 * Boolean coercion that survives the wire: JSON bool, 0/1, or "true"/"1".
 * Strict `typeof === "boolean"` used to turn `"true"` / `1` into `false`.
 */
function bool(value: unknown, fallback = false): boolean {
  if (typeof value === "boolean") return value;
  if (typeof value === "number") return Number.isFinite(value) && value !== 0;
  if (typeof value === "string") {
    const v = value.trim().toLowerCase();
    if (v === "true" || v === "1" || v === "yes") return true;
    if (v === "false" || v === "0" || v === "no" || v === "") return false;
  }
  return fallback;
}

function id(value: unknown): ApiId {
  if (typeof value === "number" || typeof value === "string") return value;
  return 0;
}

function flagList(value: unknown): PlaybackAudioFlag[] {
  if (!Array.isArray(value)) return [];
  return value
    .map((v) => str(v).trim().toLowerCase())
    .filter((v) => v.length > 0) as PlaybackAudioFlag[];
}

export function normalizePlaybackAudioTrack(raw: unknown): PlaybackAudioTrack {
  const r = asRaw(raw);
  const track: PlaybackAudioTrack = {
    id: id(r.id ?? r.slug),
    language: str(r.language).toLowerCase(),
    flags: flagList(r.flags),
    // Missing `embedded` is treated as in-container (the common case).
    embedded: r.embedded === undefined ? true : bool(r.embedded, true),
  };
  const label = strOrNull(r.label);
  if (label !== undefined) track.label = label;
  const title = strOrNull(r.title);
  if (title !== undefined) track.title = title;
  const url = strOrNull(r.url);
  if (url !== undefined) track.url = url;
  const idx = optNum(r.track_index ?? r.index);
  if (idx !== undefined) track.track_index = idx;
  const mpvId = optNum(r.mpv_track_id);
  if (mpvId !== undefined) track.mpv_track_id = mpvId;
  const hlsId = strOrNull(r.hls_track_id ?? r.slug);
  if (hlsId !== undefined) track.hls_track_id = hlsId;
  const format = strOrNull(r.format);
  if (format !== undefined) track.format = format.toLowerCase();
  const taskFileId = strOrNull(r.task_file_id);
  if (taskFileId !== undefined) track.task_file_id = taskFileId;
  return track;
}

export function normalizePlaybackSubtitleTrack(
  raw: unknown,
): PlaybackSubtitleTrack {
  const r = asRaw(raw);
  const assUrl = strOrNull(r.ass_url);
  const srtUrl = strOrNull(r.srt_url);
  const vttUrl = strOrNull(r.vtt_url);
  const rawUrl = strOrNull(r.url) ?? assUrl ?? vttUrl ?? srtUrl;
  // Backend HLS playback (`media_catalog.py`) returns external subtitle tracks
  // with `ass_url`/`vtt_url`/`srt_url`/`url` and omits `embedded` — those are
  // external files (`embedded: false`). Only treat as embedded when no external
  // URL is supplied or `embedded` is explicitly truthy.
  const embedded =
    r.embedded === undefined ? !rawUrl : bool(r.embedded, !rawUrl);
  const track: PlaybackSubtitleTrack = {
    id: id(r.id ?? r.slug),
    language: str(r.language ?? r.lang).toLowerCase(),
    embedded,
  };
  const title = strOrNull(r.title);
  if (title !== undefined) track.title = title;
  const label = strOrNull(r.label);
  if (label !== undefined) track.label = label;
  if (rawUrl !== undefined) track.url = rawUrl;
  const idx = optNum(r.track_index ?? r.index);
  if (idx !== undefined) track.track_index = idx;
  const mpvId = optNum(r.mpv_track_id);
  if (mpvId !== undefined) track.mpv_track_id = mpvId;
  const hlsId = strOrNull(r.hls_track_id ?? r.slug);
  if (hlsId !== undefined) track.hls_track_id = hlsId;
  const explicitFormat = strOrNull(r.format);
  if (explicitFormat !== undefined) {
    track.format = explicitFormat.toLowerCase();
  } else if (assUrl && rawUrl === assUrl) {
    track.format = "ass";
  } else if (srtUrl && rawUrl === srtUrl) {
    track.format = "srt";
  } else if (vttUrl && rawUrl === vttUrl) {
    track.format = "vtt";
  }
  if (r.is_forced !== undefined) track.is_forced = bool(r.is_forced, false);
  return track;
}

export function normalizePlaybackHlsVariant(raw: unknown): PlaybackHlsVariant {
  const r = asRaw(raw);
  const height = num(r.height);
  const width = num(r.width);
  const idStr = str(r.id ?? r.name) || (height > 0 ? `${height}p` : "default");
  const label = str(r.label ?? r.name) || idStr;
  const variant: PlaybackHlsVariant = {
    id: idStr,
    label,
    width,
    height,
    bandwidth: num(r.bandwidth),
  };
  const codecs = strOrNull(r.codecs);
  if (codecs !== undefined) variant.codecs = codecs;
  if (r.default !== undefined) variant.default = bool(r.default, false);
  return variant;
}

export function normalizePlaybackHls(raw: unknown): PlaybackHls | null {
  if (raw === null || raw === undefined) return null;
  const r = asRaw(raw);
  const masterUrl = str(r.master_url ?? r.url).trim();
  if (!masterUrl) return null;
  const hls: PlaybackHls = {
    asset_id: str(r.asset_id ?? r.assetId ?? r.id),
    master_url: masterUrl,
    format: "hls",
    variants: Array.isArray(r.variants)
      ? r.variants.map(normalizePlaybackHlsVariant)
      : [],
  };
  const expires = optNum(r.token_expires_in ?? r.expires_in);
  if (expires !== undefined) hls.token_expires_in = expires;
  return hls;
}

export function normalizePlaybackScrubPreview(
  raw: unknown,
): PlaybackScrubPreview | null {
  if (raw === null || raw === undefined) return null;
  const r = asRaw(raw);
  const rawAtlases = Array.isArray(r.atlases) ? r.atlases : [];
  const atlases: PlaybackScrubAtlas[] = [];
  for (let i = 0; i < rawAtlases.length; i += 1) {
    const entry = asRaw(rawAtlases[i]);
    const url = str(entry.url).trim();
    if (!url) continue;
    atlases.push({ index: optNum(entry.index) ?? i, url });
  }
  if (atlases.length === 0) return null;
  atlases.sort((a, b) => a.index - b.index);
  const tileWidth = Math.max(1, Math.trunc(num(r.tile_width) || 320));
  const tileHeight = Math.max(1, Math.trunc(num(r.tile_height) || 180));
  const cols = Math.max(1, Math.trunc(num(r.cols ?? r.columns) || 5));
  const rows = Math.max(1, Math.trunc(num(r.rows) || 5));
  const intervalSec = Math.max(0.1, num(r.interval_sec) || 10);
  const count = Math.max(1, Math.trunc(num(r.count ?? r.thumb_count) || atlases.length * cols * rows));
  const vttUrl = strOrNull(r.vtt_url);
  const posterUrl = strOrNull(r.poster_url);
  return {
    version: Math.max(1, Math.trunc(num(r.version) || 1)),
    tile_width: tileWidth,
    tile_height: tileHeight,
    cols,
    rows,
    interval_sec: intervalSec,
    count,
    atlases,
    ...(vttUrl !== undefined ? { vtt_url: vttUrl } : {}),
    ...(posterUrl !== undefined ? { poster_url: posterUrl } : {}),
  };
}

export function normalizePlaybackSegment(raw: unknown): PlaybackSegment {
  const r = asRaw(raw);
  return {
    index: num(r.index),
    start: num(r.start),
    end: num(r.end),
    url: str(r.url),
    available: bool(r.available, true),
  };
}

export function normalizePlaybackStream(raw: unknown): PlaybackStream {
  const r = asRaw(raw);
  const segments = Array.isArray(r.segments)
    ? r.segments.map(normalizePlaybackSegment)
    : [];
  const complete = bool(r.complete);
  const maxSeekableBytes = num(r.max_seekable_bytes);
  // `ready` is the worker's stream_ready flag (aliases: `stream_ready`).
  // The flag is advisory: a non-empty seekable prefix is what actually lets
  // progressive playback start (contract §3.2 — segment URLs only exist
  // inside `max_seekable_bytes`), so a stale/false flag must not block it.
  const readyFlag = bool(r.ready ?? r.stream_ready);
  const ready = complete || readyFlag || maxSeekableBytes > 0;
  const stream: PlaybackStream = {
    ready,
    complete,
    max_seekable_bytes: maxSeekableBytes,
    percent_downloaded: num(r.percent_downloaded),
    percent_seekable: num(r.percent_seekable),
    segment_size: num(r.segment_size),
    segments,
  };
  const size = optNum(r.size_bytes);
  if (size !== undefined) stream.size_bytes = size;
  const indexUrl = strOrNull(r.index_url ?? r.indexUrl);
  if (indexUrl !== undefined) stream.index_url = indexUrl;
  return stream;
}

export function normalizePlaybackVideo(raw: unknown): PlaybackVideo {
  const r = asRaw(raw);
  const video: PlaybackVideo = {
    size_bytes: num(r.size_bytes),
    container: str(r.container).toLowerCase() || "mkv",
  };
  const taskFileId = strOrNull(r.task_file_id ?? r.taskFileId ?? r.file_id);
  if (taskFileId !== undefined) video.task_file_id = taskFileId;
  // `url: null` is the incomplete case — do not treat as a playable URL.
  if (typeof r.url === "string" && r.url.length > 0) video.url = r.url;
  const durationMs = optNum(r.duration_ms ?? r.durationMs);
  if (durationMs !== undefined) video.duration_ms = durationMs;
  if (r.primary !== undefined) video.primary = bool(r.primary, true);
  return video;
}

export function normalizePlaybackEpisode(raw: unknown): PlaybackEpisode {
  const r = asRaw(raw);
  const episode: PlaybackEpisode = {
    id: id(r.id ?? r.episode_id ?? r.task_file_id ?? r.file_id),
    season: num(r.season),
    episode: num(r.episode),
    has_primary_video:
      r.has_primary_video !== undefined
        ? bool(r.has_primary_video, true)
        : r.has_hls !== undefined
          ? bool(r.has_hls, false)
          : // Missing flag: treat as playable unless explicitly a placeholder.
            str(r.status).toLowerCase() !== "pending",
  };
  const episodeEnd = optNum(r.episode_end ?? r.episodeEnd);
  if (episodeEnd !== undefined) episode.episode_end = episodeEnd;
  const title = strOrNull(r.title);
  if (title !== undefined) episode.title = title;
  const stillUrl = strOrNull(r.still_url);
  if (stillUrl !== undefined) episode.still_url = stillUrl;
  const durationMs = optNum(r.duration_ms ?? r.durationMs);
  if (durationMs !== undefined) episode.duration_ms = durationMs;
  const sourceId = strOrNull(r.source_id);
  if (sourceId !== undefined) episode.source_id = sourceId;
  if (r.has_hls !== undefined) episode.has_hls = bool(r.has_hls, false);
  if (Array.isArray(r.audio_tracks)) {
    episode.audio_tracks = r.audio_tracks.map(normalizePlaybackAudioTrack);
  }
  if (r.stream !== undefined && r.stream !== null) {
    episode.stream = normalizePlaybackStream(r.stream);
  }
  return episode;
}

function normalizeSeasonGroup(raw: unknown): PlaybackSeasonGroup {
  const r = asRaw(raw);
  return {
    season: num(r.season),
    episodes: Array.isArray(r.episodes)
      ? r.episodes.map(normalizePlaybackEpisode)
      : [],
  };
}

export function normalizePlaybackCatalog(raw: unknown): PlaybackCatalog | undefined {
  if (raw === null || raw === undefined) return undefined;
  const r = asRaw(raw);
  const kindRaw = str(r.kind).toLowerCase();
  const groupsRaw = Array.isArray(r.groups) ? r.groups : null;
  const filesRaw = Array.isArray(r.files) ? r.files : null;
  if (!groupsRaw && !filesRaw && kindRaw !== "series" && kindRaw !== "movie") {
    return undefined;
  }
  const catalog: PlaybackCatalog = {
    kind: kindRaw === "series" || groupsRaw || filesRaw ? "series" : "movie",
  };
  if (groupsRaw) catalog.groups = groupsRaw.map(normalizeSeasonGroup);
  if (filesRaw) catalog.files = filesRaw.map(normalizePlaybackEpisode);
  return catalog;
}

function extractUrlQueryParam(rawUrl: string | undefined, param: string): string | undefined {
  if (!rawUrl) return undefined;
  try {
    const parsed = new URL(rawUrl, "https://placeholder.local");
    const val = parsed.searchParams.get(param);
    return val && val.length > 0 ? val : undefined;
  } catch {
    return undefined;
  }
}

/** Map a raw playback payload to `PlaybackResponse` (seans API shape). */
export function normalizePlayback(raw: unknown): PlaybackResponse {
  const r = asRaw(raw);
  const video = normalizePlaybackVideo(r.video);
  // `stream: null` means the worker has not reported a heartbeat yet.
  const hasStream = r.stream !== undefined && r.stream !== null;
  const stream = hasStream
    ? normalizePlaybackStream(r.stream)
    : r.max_seekable_bytes !== undefined
      ? normalizePlaybackStream(r) // flattened fallback
      : null;

  const hls = normalizePlaybackHls(r.hls);
  const releaseObj = asRaw(r.release);
  const releasesList = Array.isArray(r.releases) ? r.releases : [];
  const firstRelease = releasesList.length > 0 ? asRaw(releasesList[0]) : {};
  const extractedAssetId =
    strOrNull(r.asset_id ?? r.assetId) ??
    strOrNull(releaseObj.asset_id) ??
    strOrNull(firstRelease.asset_id) ??
    strOrNull(hls?.asset_id) ??
    extractUrlQueryParam(hls?.master_url, "asset");

  const response: PlaybackResponse = {
    media_id: id(r.media_id ?? r.mediaId ?? r.id),
    file_id: id(
      r.file_id ??
        r.fileId ??
        r.task_file_id ??
        video.task_file_id ??
        asRaw(r.video).task_file_id,
    ),
    video,
    audio_tracks: Array.isArray(r.audio_tracks)
      ? r.audio_tracks.map(normalizePlaybackAudioTrack)
      : [],
    subtitle_tracks: Array.isArray(r.subtitle_tracks)
      ? r.subtitle_tracks.map(normalizePlaybackSubtitleTrack)
      : Array.isArray(r.subtitles)
        ? r.subtitles.map(normalizePlaybackSubtitleTrack)
        : [],
    stream,
  };

  const episodeId = strOrNull(r.episode_id ?? r.episodeId);
  if (episodeId !== undefined) response.episode_id = episodeId;
  const sourceId =
    strOrNull(r.source_id ?? r.sourceId) ?? extractedAssetId;
  if (sourceId !== undefined) response.source_id = sourceId;
  const assetId = extractedAssetId;
  if (assetId !== undefined) response.asset_id = assetId;
  const modeRaw = strOrNull(r.mode)?.toLowerCase();
  if (modeRaw === "hls" || modeRaw === "legacy") response.mode = modeRaw;
  if (hls) {
    if (!hls.asset_id && assetId) hls.asset_id = assetId;
    response.hls = hls;
    if (!response.asset_id && hls.asset_id) response.asset_id = hls.asset_id;
    if (!response.source_id && hls.asset_id) response.source_id = hls.asset_id;
    if (!response.mode) response.mode = "hls";
  }
  const scrubPreview = normalizePlaybackScrubPreview(r.scrub_preview ?? r.scrubPreview);
  if (scrubPreview) response.scrub_preview = scrubPreview;
  const title = strOrNull(r.title);
  if (title !== undefined) response.title = title;
  const kind = strOrNull(r.kind);
  if (kind !== undefined) response.kind = kind;
  const season = optNum(r.season);
  if (season !== undefined) response.season = season;
  const episode = optNum(r.episode);
  if (episode !== undefined) response.episode = episode;
  const episodeEnd = optNum(r.episode_end ?? r.episodeEnd);
  if (episodeEnd !== undefined) response.episode_end = episodeEnd;
  const durationMs = optNum(r.duration_ms ?? r.durationMs);
  if (durationMs !== undefined) response.duration_ms = durationMs;
  // Top-level duration feeds the seek ceiling when video.duration_ms is null.
  if (response.duration_ms != null && response.video.duration_ms == null) {
    response.video.duration_ms = response.duration_ms;
  }

  const catalog = normalizePlaybackCatalog(r.catalog);
  if (catalog) response.catalog = catalog;
  // Derive a minimal catalog from top-level series fields when absent.
  if (!response.catalog && (response.kind === "series" || response.season != null)) {
    if (response.kind === "series") {
      response.catalog = { kind: "series" };
    }
  }
  return response;
}
