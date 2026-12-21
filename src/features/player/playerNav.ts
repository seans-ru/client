/**
 * Player navigation (M7 + issue #89). Supports `#/player/episode/:id`,
 * `#/player/source/:id`, and legacy `#/player/:fileId`, with optional
 * `sessionStorage` context so PlayerScreen can open HLS targets immediately
 * without an extra resolve round-trip.
 */

import { ROUTES } from "../../lib/routeResolver";

export type OpenPlayerNavOptions = {
  /** Resume position in seconds (M9 history will pass `position_sec`). */
  startAt?: number | null;
};

export type OpenPlayerTargetInput = {
  mediaId?: string | number | null;
  episodeId?: string | number | null;
  sourceId?: string | number | null;
  legacyFileId?: string | number | null;
  season?: number | null;
  episode?: number | null;
};

export type PlayerNavContext = {
  mediaId?: string | null;
  episodeId?: string | null;
  sourceId?: string | null;
  legacyFileId?: string | null;
  season?: number | null;
  episode?: number | null;
  startAt?: number | null;
};

/** sessionStorage key used to hand `startAt` to PlayerScreen on mount. */
export const PLAYER_START_AT_KEY = "seans.player.startAt";
/** sessionStorage key used to hand playback hints (mediaId/season/episode). */
export const PLAYER_CTX_KEY = "seans.player.ctx";

function stashStartAt(startAt: number | null | undefined): void {
  try {
    if (startAt != null && Number.isFinite(startAt) && startAt > 0) {
      window.sessionStorage.setItem(PLAYER_START_AT_KEY, String(startAt));
    } else {
      window.sessionStorage.removeItem(PLAYER_START_AT_KEY);
    }
  } catch {
    // resume is best-effort
  }
}

function stashContext(ctx: PlayerNavContext | null): void {
  try {
    if (!ctx) {
      window.sessionStorage.removeItem(PLAYER_CTX_KEY);
    } else {
      window.sessionStorage.setItem(PLAYER_CTX_KEY, JSON.stringify(ctx));
    }
  } catch {
    // context hint is best-effort
  }
}

function toNonEmptyStr(v: string | number | null | undefined): string | null {
  if (v === undefined || v === null) return null;
  const s = String(v).trim();
  return s.length > 0 ? s : null;
}

/**
 * Navigate to the player for `fileId` with an optional resume position.
 * Preserved for legacy callers.
 */
export function openPlayer(
  fileId: string | number,
  options: OpenPlayerNavOptions = {},
): void {
  openPlayerTarget(
    { legacyFileId: fileId },
    options,
  );
}

/**
 * Navigate to the player using stable `episodeId` / `sourceId` or legacy
 * `legacyFileId`, stashing optional media/season/episode hints in
 * `sessionStorage` so `PlayerScreen` skips `/api/library`.
 */
export function openPlayerTarget(
  target: OpenPlayerTargetInput,
  options: OpenPlayerNavOptions = {},
): void {
  if (typeof window === "undefined") return;
  stashStartAt(options.startAt);
  const mediaId = toNonEmptyStr(target.mediaId);
  const episodeId = toNonEmptyStr(target.episodeId);
  const sourceId = toNonEmptyStr(target.sourceId);
  const legacyFileId = toNonEmptyStr(target.legacyFileId);

  const hasContext =
    mediaId != null ||
    episodeId != null ||
    sourceId != null ||
    legacyFileId != null ||
    target.season != null ||
    target.episode != null;
  stashContext(
    hasContext
      ? {
          mediaId,
          episodeId,
          sourceId,
          legacyFileId,
          season: target.season ?? null,
          episode: target.episode ?? null,
          startAt:
            options.startAt != null && Number.isFinite(options.startAt) && options.startAt > 0
              ? options.startAt
              : null,
        }
      : null,
  );

  const hash = episodeId
    ? ROUTES.playerEpisode(episodeId)
    : sourceId
      ? ROUTES.playerSource(sourceId)
      : legacyFileId
        ? ROUTES.player(legacyFileId)
        : mediaId
          ? ROUTES.playerSource(mediaId)
          : null;
  if (!hash) return;
  if (window.location.hash !== hash) {
    window.location.hash = hash;
  } else {
    window.dispatchEvent(new CustomEvent("seans:player-open"));
  }
}

/**
 * Read and clear a stashed resume position. Returns `null` when absent.
 * Called once per PlayerScreen mount.
 */
export function consumeStartAt(): number | null {
  if (typeof window === "undefined") return null;
  try {
    const raw = window.sessionStorage.getItem(PLAYER_START_AT_KEY);
    if (raw == null) return null;
    window.sessionStorage.removeItem(PLAYER_START_AT_KEY);
    const parsed = Number(raw);
    return Number.isFinite(parsed) && parsed > 0 ? parsed : null;
  } catch {
    return null;
  }
}

/** Read and clear stashed player context hints (one-shot on route entry). */
export function consumePlayerContext(): PlayerNavContext | null {
  if (typeof window === "undefined") return null;
  try {
    const raw = window.sessionStorage.getItem(PLAYER_CTX_KEY);
    if (!raw) return null;
    window.sessionStorage.removeItem(PLAYER_CTX_KEY);
    const parsed = JSON.parse(raw) as Partial<PlayerNavContext>;
    if (!parsed || typeof parsed !== "object") return null;
    return {
      mediaId: toNonEmptyStr(parsed.mediaId),
      episodeId: toNonEmptyStr(parsed.episodeId),
      sourceId: toNonEmptyStr(parsed.sourceId),
      legacyFileId: toNonEmptyStr(parsed.legacyFileId),
      season: typeof parsed.season === "number" && Number.isFinite(parsed.season) ? parsed.season : null,
      episode: typeof parsed.episode === "number" && Number.isFinite(parsed.episode) ? parsed.episode : null,
      startAt:
        typeof parsed.startAt === "number" && Number.isFinite(parsed.startAt) && parsed.startAt > 0
          ? parsed.startAt
          : null,
    };
  } catch {
    return null;
  }
}
