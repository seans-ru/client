/**
 * Media lookup hook (issue #89): resolves `mediaId`, `episodeId`, and
 * `sourceId` for `#/player/episode/:id`, `#/player/source/:id`, and legacy
 * `#/player/:fileId` without requiring `GET /api/library`.
 *
 * Resolution order:
 * 1. `sessionStorage` navigation context (`navCtx.mediaId`) → instant (0 requests).
 * 2. `#/player/episode/:id` → `GET /api/catalog/resolve?episode_id=`.
 * 3. `#/player/source/:id` → `GET /api/catalog/resolve?asset_id=`.
 * 4. Legacy `#/player/:fileId` → `GET /api/catalog/resolve?task_file_id=`,
 *    falling back to `GET /api/library` only on 404 / legacy servers.
 */

import { useEffect, useRef, useState } from "react";
import { ApiError } from "../../api/client";
import { fetchLibrary, resolveCatalogPlaybackTarget } from "../../api/endpoints";
import type { ApiId } from "../../api/types";
import type { PlayerRouteMatch } from "../../lib/routeResolver";
import type { PlayerNavContext } from "./playerNav";

/** Fallback media context (TheIntroDB) when a legacy lookup misses. */
export type MediaLookupFallback = {
  mediaId: ApiId;
  season: number | null;
  episode: number | null;
};

export type MediaLookupStatus = "pending" | "found" | "missing";

export type MediaLookupState = {
  mediaId: ApiId | null;
  episodeId: string | null;
  sourceId: string | null;
  /** Legacy `task_file_id` if resolved from a legacy route. */
  legacyFileId: string | null;
  /** Season/episode for the playback API (`?season=&episode=`). */
  episodeCtx: { season: number | null; episode: number | null };
  status: MediaLookupStatus;
  /** Override season/episode (same-file episode switch). */
  setEpisodeCtx: (ctx: {
    season: number | null;
    episode: number | null;
  }) => void;
};

/** Legacy fallback: resolve media id + season/episode for a task file id via `/api/library`. */
export async function resolveFileMedia(
  fileId: string,
): Promise<{
  mediaId: ApiId;
  season: number | null;
  episode: number | null;
  hasPrimaryVideo: boolean;
} | null> {
  const items = await fetchLibrary();
  for (const item of items) {
    for (const file of item.files) {
      if (String(file.id) === String(fileId)) {
        return {
          mediaId: item.media_item.id,
          season: file.season ?? null,
          episode: file.episode ?? null,
          hasPrimaryVideo: true,
        };
      }
    }
  }
  return null;
}

/**
 * Resolve media/episode metadata for a route target without depending on
 * `/api/library` (except as a last-resort fallback for legacy numeric ids).
 */
export async function resolveRouteTarget(
  route: PlayerRouteMatch,
  navCtx?: PlayerNavContext | null,
): Promise<{
  mediaId: ApiId;
  episodeId: string | null;
  sourceId: string | null;
  legacyFileId: string | null;
  season: number | null;
  episode: number | null;
} | null> {
  if (navCtx?.mediaId != null) {
    return {
      mediaId: navCtx.mediaId,
      episodeId: route.kind === "episode" ? route.id : (navCtx.episodeId ?? null),
      sourceId: route.kind === "source" ? route.id : (navCtx.sourceId ?? null),
      legacyFileId:
        route.kind === "legacy" ? route.id : (navCtx.legacyFileId ?? null),
      season: navCtx.season ?? null,
      episode: navCtx.episode ?? null,
    };
  }

  if (route.kind === "episode") {
    const resolved = await resolveCatalogPlaybackTarget({ episodeId: route.id });
    return {
      mediaId: resolved.media_id,
      episodeId: resolved.episode_id ?? route.id,
      sourceId: resolved.asset_id,
      legacyFileId:
        resolved.legacy_task_file_id != null
          ? String(resolved.legacy_task_file_id)
          : null,
      season: resolved.season,
      episode: resolved.episode,
    };
  }

  if (route.kind === "source") {
    try {
      const resolved = await resolveCatalogPlaybackTarget({ assetId: route.id });
      return {
        mediaId: resolved.media_id,
        episodeId: resolved.episode_id,
        sourceId: resolved.asset_id ?? route.id,
        legacyFileId:
          resolved.legacy_task_file_id != null
            ? String(resolved.legacy_task_file_id)
            : null,
        season: resolved.season,
        episode: resolved.episode,
      };
    } catch (cause) {
      // Opening a movie directly via `#/player/source/{mediaId}` when resolve 404s.
      // Do NOT pass `mediaId` back as `sourceId`, otherwise `GET /playback?asset_id={mediaId}`
      // fails to match `HlsAsset.id` and returns 404.
      if (cause instanceof ApiError && cause.status === 404) {
        return {
          mediaId: route.id,
          episodeId: null,
          sourceId: null,
          legacyFileId: null,
          season: null,
          episode: null,
        };
      }
      throw cause;
    }
  }

  // Legacy `#/player/{taskFileId}`: try `/api/catalog/resolve` first so
  // catalog content opened via legacy link still works without `/api/library`.
  try {
    const resolved = await resolveCatalogPlaybackTarget({
      taskFileId: route.id,
    });
    return {
      mediaId: resolved.media_id,
      episodeId: resolved.episode_id,
      sourceId: resolved.asset_id,
      legacyFileId: route.id,
      season: resolved.season,
      episode: resolved.episode,
    };
  } catch {
    const legacy = await resolveFileMedia(route.id);
    if (!legacy) return null;
    return {
      mediaId: legacy.mediaId,
      episodeId: null,
      sourceId: null,
      legacyFileId: route.id,
      season: legacy.season,
      episode: legacy.episode,
    };
  }
}

/**
 * Resolve media id + season/episode for the active player route (`episode`,
 * `source`, or `legacy`).
 */
export function useMediaLookup(
  route: PlayerRouteMatch | null,
  fallback: MediaLookupFallback | null,
  navCtx?: PlayerNavContext | null,
): MediaLookupState {
  const routeKey = route ? `${route.kind}:${route.id}` : "";
  const initialMediaId = navCtx?.mediaId ?? null;
  const initialEpisodeId =
    route?.kind === "episode" ? route.id : (navCtx?.episodeId ?? null);
  const initialSourceId =
    route?.kind === "source" ? route.id : (navCtx?.sourceId ?? null);
  const initialLegacyFileId =
    route?.kind === "legacy" ? route.id : (navCtx?.legacyFileId ?? null);

  const [mediaId, setMediaId] = useState<ApiId | null>(initialMediaId);
  const [episodeId, setEpisodeId] = useState<string | null>(initialEpisodeId);
  const [sourceId, setSourceId] = useState<string | null>(initialSourceId);
  const [legacyFileId, setLegacyFileId] = useState<string | null>(initialLegacyFileId);
  const [mediaResolve, setMediaResolve] = useState<MediaLookupStatus>(
    initialMediaId != null ? "found" : "pending",
  );
  const [episodeCtx, setEpisodeCtx] = useState<{
    season: number | null;
    episode: number | null;
  }>({
    season: navCtx?.season ?? null,
    episode: navCtx?.episode ?? null,
  });

  const prevRouteRef = useRef<string | null>(null);
  const resolvedRouteRef = useRef<string | null>(
    initialMediaId != null ? routeKey : null,
  );

  useEffect(() => {
    let cancelled = false;
    if (prevRouteRef.current !== routeKey) {
      prevRouteRef.current = routeKey;
      resolvedRouteRef.current = null;
      setEpisodeId(route?.kind === "episode" ? route.id : null);
      setSourceId(route?.kind === "source" ? route.id : null);
      setLegacyFileId(route?.kind === "legacy" ? route.id : null);
      if (navCtx?.mediaId != null) {
        resolvedRouteRef.current = routeKey;
        setMediaId(navCtx.mediaId);
        setEpisodeId(route?.kind === "episode" ? route.id : (navCtx.episodeId ?? null));
        setSourceId(route?.kind === "source" ? route.id : (navCtx.sourceId ?? null));
        setLegacyFileId(route?.kind === "legacy" ? route.id : (navCtx.legacyFileId ?? null));
        setEpisodeCtx({
          season: navCtx.season ?? null,
          episode: navCtx.episode ?? null,
        });
        setMediaResolve("found");
        return;
      }
      setMediaId(null);
      setEpisodeCtx({ season: null, episode: null });
    }

    if (!route) {
      setMediaResolve("missing");
      return;
    }

    if (resolvedRouteRef.current === routeKey) {
      return;
    }

    setMediaResolve("pending");
    void (async () => {
      try {
        const ctx = await resolveRouteTarget(route, navCtx);
        if (cancelled) return;
        if (ctx) {
          resolvedRouteRef.current = routeKey;
          setMediaId(ctx.mediaId);
          setEpisodeId(ctx.episodeId);
          setSourceId(ctx.sourceId);
          setLegacyFileId(ctx.legacyFileId);
          setEpisodeCtx({ season: ctx.season, episode: ctx.episode });
          setMediaResolve("found");
        } else if (fallback?.mediaId != null) {
          resolvedRouteRef.current = routeKey;
          setMediaId(fallback.mediaId);
          setEpisodeCtx({
            season: fallback.season,
            episode: fallback.episode,
          });
          setMediaResolve("found");
        } else {
          setMediaResolve("missing");
        }
      } catch {
        if (cancelled) return;
        if (fallback?.mediaId != null) {
          resolvedRouteRef.current = routeKey;
          setMediaId(fallback.mediaId);
          setMediaResolve("found");
        } else {
          setMediaResolve("missing");
        }
      }
    })();

    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [routeKey, fallback?.mediaId, fallback?.season, fallback?.episode]);

  return {
    mediaId,
    episodeId,
    sourceId,
    legacyFileId,
    episodeCtx,
    status: mediaResolve,
    setEpisodeCtx,
  };
}
