/**
 * Seamless HLS URL refresh on HTTP 401/403 (`player://url-expired`).
 *
 * When libmpv detects an expired `?st=` stream token (4h TTL) or expired
 * presigned S3 URL (72h TTL), Rust emits `player://url-expired`. This hook
 * refetches a fresh master URL (`POST /api/media/{id}/hls/refresh-token`,
 * falling back to `GET /api/media/{id}/playback`) and triggers an in-place
 * `player.reload` preserving position, pause state, `hls-bitrate`, audio/sub
 * selections, and updated `scrub_preview` atlases (max 3 consecutive retries).
 */

import { useCallback, useEffect, useRef } from "react";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { fetchPlayback, refreshHlsToken } from "../../api/endpoints";
import type {
  PlaybackAudioTrack,
  PlaybackResponse,
  PlaybackScrubPreview,
  PlaybackSubtitleTrack,
} from "../../api/playback";
import type { ApiId } from "../../api/types";
import { isExternalAudioTrack, selectExternalSubUrls } from "./audioTrackHelpers";
import {
  PLAYER_URL_EXPIRED_EVENT,
  type PlayerSnapshot,
  type PlayerUrlExpiredPayload,
} from "./playerTypes";
import type { ReloadPlayerOptions } from "./playerApi";

/** Maximum consecutive 401/403 auto-refresh attempts before surfacing an error. */
export const MAX_HLS_REFRESH_ATTEMPTS = 3;

/** Pure retry/cooldown state machine for HLS URL refresh (unit-testable). */
export class HlsRefreshController {
  private attempts = 0;
  private inFlight = false;
  private readonly maxAttempts: number;

  constructor(maxAttempts = MAX_HLS_REFRESH_ATTEMPTS) {
    this.maxAttempts = Math.max(1, maxAttempts);
  }

  /** Try to begin a refresh cycle. Returns `false` if in-flight or exhausted. */
  tryBegin(): { ok: true; attempt: number } | { ok: false; reason: "in_flight" | "exhausted" } {
    if (this.inFlight) return { ok: false, reason: "in_flight" };
    if (this.attempts >= this.maxAttempts) return { ok: false, reason: "exhausted" };
    this.attempts += 1;
    this.inFlight = true;
    return { ok: true, attempt: this.attempts };
  }

  finish(): void {
    this.inFlight = false;
  }

  /** Reset consecutive failure count once mpv successfully loads the file. */
  markFileLoaded(): void {
    this.attempts = 0;
    this.inFlight = false;
  }

  /** Reset all state (e.g. on media/episode switch). */
  reset(): void {
    this.attempts = 0;
    this.inFlight = false;
  }

  get attemptCount(): number {
    return this.attempts;
  }

  get isInFlight(): boolean {
    return this.inFlight;
  }
}

/** Resolve a fresh HLS master URL (+ optional scrub preview) with fallback. */
export async function fetchFreshHlsSource(args: {
  mediaId: ApiId;
  assetId?: string | null;
  episodeId?: string | null;
  season?: number | null;
  episode?: number | null;
  audioTracks?: readonly PlaybackAudioTrack[];
  subtitleTracks?: readonly PlaybackSubtitleTrack[];
}): Promise<{
  masterUrl: string;
  assetId: string | null;
  scrubPreview: PlaybackScrubPreview | null;
  externalAudioUrls: string[];
  externalSubUrls: string[];
}> {
  const fromTracksAudio = (tracks?: readonly PlaybackAudioTrack[]) =>
    (tracks ?? [])
      .filter((t) => isExternalAudioTrack(t) && Boolean(t.url))
      .map((t) => t.url as string);
  const fromTracksSubs = (tracks?: readonly PlaybackSubtitleTrack[]) =>
    selectExternalSubUrls(tracks ?? []);

  try {
    const refreshed = await refreshHlsToken(args.mediaId, {
      assetId: args.assetId,
      episodeId: args.episodeId,
      season: args.season,
      episode: args.episode,
    });
    if (refreshed.master_url) {
      return {
        masterUrl: refreshed.master_url,
        assetId: refreshed.asset_id ?? args.assetId ?? null,
        scrubPreview: refreshed.scrub_preview ?? null,
        externalAudioUrls: fromTracksAudio(args.audioTracks),
        externalSubUrls: fromTracksSubs(args.subtitleTracks),
      };
    }
  } catch {
    // Fall back to full `/playback` refetch on legacy/404 servers.
  }

  let playback: PlaybackResponse;
  try {
    playback = await fetchPlayback(args.mediaId, {
      episodeId: args.episodeId,
      assetId: args.assetId,
      season: args.season,
      episode: args.episode,
    });
  } catch (firstErr) {
    // If the previously pinned asset_id was deleted/replaced, retry without assetId
    // so the backend resolves the current active release for this episode.
    if (args.assetId) {
      playback = await fetchPlayback(args.mediaId, {
        episodeId: args.episodeId,
        season: args.season,
        episode: args.episode,
      });
    } else {
      throw firstErr;
    }
  }
  const masterUrl = playback.hls?.master_url || playback.video.url || "";
  if (!masterUrl) {
    throw new Error("Не удалось обновить ссылку на воспроизведение");
  }
  return {
    masterUrl,
    assetId: playback.asset_id ?? playback.hls?.asset_id ?? args.assetId ?? null,
    scrubPreview: playback.scrub_preview ?? null,
    externalAudioUrls: fromTracksAudio(playback.audio_tracks ?? args.audioTracks),
    externalSubUrls: fromTracksSubs(playback.subtitle_tracks ?? args.subtitleTracks),
  };
}

export type UseHlsUrlRefreshOptions = {
  /** Media id for `POST /api/media/{id}/hls/refresh-token` (null disables). */
  mediaId: ApiId | null;
  assetId?: string | null;
  episodeId?: string | null;
  season?: number | null;
  episode?: number | null;
  audioTracks?: readonly PlaybackAudioTrack[];
  subtitleTracks?: readonly PlaybackSubtitleTrack[];
  snapshot: PlayerSnapshot;
  reload: (url: string, options?: ReloadPlayerOptions) => Promise<void>;
  /** Called when fresh `scrub_preview` atlases arrive after refresh. */
  onScrubPreview?: (preview: PlaybackScrubPreview | null) => void;
  /** Called after `file_loaded` restores playback to re-apply `aid`/`sid`. */
  onRestored?: () => void;
  /** Called if all 3 consecutive refresh attempts fail. */
  onExhausted?: (message: string) => void;
};

export function useHlsUrlRefresh({
  mediaId,
  assetId = null,
  episodeId = null,
  season = null,
  episode = null,
  audioTracks,
  subtitleTracks,
  snapshot,
  reload,
  onScrubPreview,
  onRestored,
  onExhausted,
}: UseHlsUrlRefreshOptions): { attempts: number } {
  const controllerRef = useRef<HlsRefreshController | null>(null);
  if (!controllerRef.current) {
    controllerRef.current = new HlsRefreshController(MAX_HLS_REFRESH_ATTEMPTS);
  }
  const pendingRestoreRef = useRef(false);
  const wasLoadedRef = useRef(false);

  const snapshotRef = useRef(snapshot);
  snapshotRef.current = snapshot;
  const reloadRef = useRef(reload);
  reloadRef.current = reload;
  const onScrubPreviewRef = useRef(onScrubPreview);
  onScrubPreviewRef.current = onScrubPreview;
  const onRestoredRef = useRef(onRestored);
  onRestoredRef.current = onRestored;
  const onExhaustedRef = useRef(onExhausted);
  onExhaustedRef.current = onExhausted;
  const tracksRef = useRef({ audioTracks, subtitleTracks });
  tracksRef.current = { audioTracks, subtitleTracks };

  // Reset controller when switching media/episode.
  useEffect(() => {
    controllerRef.current?.reset();
    pendingRestoreRef.current = false;
    wasLoadedRef.current = false;
  }, [mediaId, episodeId]);

  // Clear retry budget and re-apply audio/sub once the reloaded file finishes loading.
  useEffect(() => {
    if (snapshot.file_loaded && !wasLoadedRef.current) {
      wasLoadedRef.current = true;
      controllerRef.current?.markFileLoaded();
      if (pendingRestoreRef.current) {
        pendingRestoreRef.current = false;
        onRestoredRef.current?.();
      }
    } else if (!snapshot.file_loaded && snapshot.url_expired) {
      wasLoadedRef.current = false;
    }
  }, [snapshot.file_loaded, snapshot.url_expired]);

  const handleExpired = useCallback(
    async (payload?: PlayerUrlExpiredPayload) => {
      if (mediaId == null) return;
      const ctrl = controllerRef.current!;
      const begun = ctrl.tryBegin();
      if (!begun.ok) {
        if (begun.reason === "exhausted") {
          onExhaustedRef.current?.(
            "Срок действия ссылки истёк. Нажмите «Повторить», чтобы обновить воспроизведение.",
          );
        }
        return;
      }

      try {
        const snap = snapshotRef.current;
        const pos =
          payload && Number.isFinite(payload.position) && payload.position > 0
            ? payload.position
            : snap.position;
        const fresh = await fetchFreshHlsSource({
          mediaId,
          assetId,
          episodeId,
          season,
          episode,
          audioTracks: tracksRef.current.audioTracks,
          subtitleTracks: tracksRef.current.subtitleTracks,
        });

        if (fresh.scrubPreview) {
          onScrubPreviewRef.current?.(fresh.scrubPreview);
        }

        pendingRestoreRef.current = true;
        await reloadRef.current(fresh.masterUrl, {
          startAt: pos,
          pause: snap.pause,
          externalAudioUrls: fresh.externalAudioUrls,
          externalSubUrls: fresh.externalSubUrls,
          hlsBitrate: snap.hls_bitrate || "max",
        });
      } catch {
        // Leave controller attempt count incremented; if we hit maxAttempts,
        // surface the error state cleanly.
        if (ctrl.attemptCount >= MAX_HLS_REFRESH_ATTEMPTS) {
          onExhaustedRef.current?.(
            "Не удалось обновить ссылку на поток HLS после 3 попыток.",
          );
        }
      } finally {
        ctrl.finish();
      }
    },
    [mediaId, assetId, episodeId, season, episode],
  );

  useEffect(() => {
    if (mediaId == null) return;
    let unlisten: UnlistenFn | undefined;
    let cancelled = false;

    (async () => {
      try {
        unlisten = await listen<PlayerUrlExpiredPayload>(
          PLAYER_URL_EXPIRED_EVENT,
          (event) => {
            if (cancelled) return;
            void handleExpired(event.payload);
          },
        );
      } catch {
        // Outside Tauri (plain Vite dev) — event stream unavailable.
      }
      if (cancelled) unlisten?.();
    })();

    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [mediaId, handleExpired]);

  return { attempts: controllerRef.current.attemptCount };
}
