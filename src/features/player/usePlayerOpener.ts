/**
 * Open/reopen orchestration: pick VOD vs progressive vs waiting source,
 * retry, and the complete → seamless VOD switch. Owns `openToken`,
 * `openedMode`, the opened-as-progressive flag, and resume consumption.
 */

import { useCallback, useEffect, useRef, useState } from "react";
import { fetchFileUrl } from "../../api/endpoints";
import { ApiError } from "../../api/client";
import type { ApiId } from "../../api/types";
import type { PlaybackResponse } from "../../api/playback";
import {
  isExternalAudioTrack,
  resolveHlsBitrateForVariants,
  selectExternalSubUrls,
} from "./audioTrackHelpers";
import {
  playerSetMaxSeekable,
  progressiveStart,
  progressiveStop,
} from "./progressiveApi";
import type { PlaybackMode, SeekLimit } from "./progressiveHelpers";
import { consumeStartAt } from "./playerNav";
import { mediaKeyFromUrl } from "./extensions/mediaKey";
import type { OpenInfo } from "./extensions/types";
import type { MediaLookupStatus } from "./useMediaLookup";
import type { UsePlayerState } from "./usePlayer";

export type UsePlayerOpenerOptions = {
  player: UsePlayerState;
  fileId: string;
  /** Stable episode id when playing `#/player/episode/:id`. */
  episodeId?: string | null;
  /** Stable asset/source id when playing `#/player/source/:id`. */
  sourceId?: string | null;
  /** User-selected HLS bitrate cap (`"no"` = ABR or bps). */
  hlsQuality?: string;
  /** Resume position handed over by navigation (M9). */
  startAt?: number | null;
  /** Room playback (M10): opens HLS or classic VOD without history tracking. */
  roomMode: boolean;
  mediaId: ApiId | null;
  /** Media id lookup gate from `useMediaLookup`. */
  mediaResolve: MediaLookupStatus;
  playback: PlaybackResponse | null;
  /** `usePlayback.status` — hold gate + legacy fallback branch. */
  playbackStatus: "loading" | "ready" | "error";
  canPlay: boolean;
  /** Stream-derived mode from `usePlayback` (complete → VOD switch trigger). */
  mode: PlaybackMode;
  limit: SeekLimit;
  /** Fired after each successful open (extension runtime fan-out, §S2.2). */
  onOpened?: (info: OpenInfo) => void;
};

export type UsePlayerOpenerResult = {
  /**
   * How the file was actually opened. `usePlayback.mode` derives from the
   * stream snapshot which can lag behind reality (complete file with a stale
   * heartbeat); this tracks what we really started.
   */
  openedMode: "vod" | "progressive" | null;
  /** Re-run the open effect (retry button / same-file episode switch). */
  retryOpen: () => void;
  /** Episode switch: stop the progressive source and clear resume state. */
  resetForEpisodeSwitch: () => void;
  /** True while the progressive range source is active (guard sync). */
  openedAsProgressiveRef: { current: boolean };
};

export function usePlayerOpener({
  player,
  fileId,
  episodeId = null,
  sourceId = null,
  hlsQuality = "max",
  startAt,
  roomMode,
  mediaId,
  mediaResolve,
  playback,
  playbackStatus,
  canPlay,
  mode,
  limit,
  onOpened,
}: UsePlayerOpenerOptions): UsePlayerOpenerResult {
  const [openToken, setOpenToken] = useState(0);
  const targetKey = episodeId ?? sourceId ?? fileId;
  const lastFileRef = useRef<string | null>(null);
  const onOpenedRef = useRef(onOpened);
  onOpenedRef.current = onOpened;
  /**
   * How the file was actually opened. `usePlayback.mode` derives from the
   * stream snapshot which can lag behind reality (complete file with a stale
   * heartbeat); this tracks what we really started.
   */
  const [openedMode, setOpenedMode] = useState<"vod" | "progressive" | null>(
    null,
  );

  // Consume a resume position once per target id (clean M9 hook).
  const resumeAt = useRef<number | null>(null);
  if (lastFileRef.current !== targetKey) {
    lastFileRef.current = targetKey;
    resumeAt.current = startAt ?? consumeStartAt();
  }

  const openedAsProgressiveRef = useRef(false);

  const snapshotRef = useRef(player.snapshot);
  snapshotRef.current = player.snapshot;
  const limitRef = useRef(limit);
  limitRef.current = limit;
  const canPlayRef = useRef(canPlay);
  canPlayRef.current = canPlay;

  const buildOpenMeta = (url: string, pb: PlaybackResponse | null) => {
    const resolvedMediaId = mediaId != null ? String(mediaId) : (pb ? String(pb.media_id) : null);
    const resolvedEpisodeId = episodeId ?? pb?.episode_id ?? null;
    const resolvedSourceId =
      sourceId ?? pb?.source_id ?? pb?.asset_id ?? pb?.hls?.asset_id ?? null;
    const contentKey = resolvedEpisodeId
      ? `ep:${resolvedEpisodeId}`
      : resolvedSourceId
        ? `src:${resolvedSourceId}`
        : resolvedMediaId
          ? `media:${resolvedMediaId}`
          : targetKey;
    const legacyKeys = [
      fileId,
      mediaKeyFromUrl(url),
      url,
    ].filter((k): k is string => Boolean(k));
    return {
      mediaId: resolvedMediaId,
      episodeId: resolvedEpisodeId,
      sourceId: resolvedSourceId,
      season: pb?.season ?? null,
      episode: pb?.episode ?? null,
      contentKey,
      legacyKeys,
      scrubPreview: pb?.scrub_preview ?? null,
    };
  };

  // complete → seamless VOD switch (keep position, no user scroll).
  useEffect(() => {
    if (roomMode) return;
    if (mode !== "vod" || !playback?.stream?.complete) return;
    if (!openedAsProgressiveRef.current) return;
    openedAsProgressiveRef.current = false;
    void progressiveStop().catch(() => {});
    void playerSetMaxSeekable(null).catch(() => {});
    const position = snapshotRef.current.position;
    setOpenToken((t) => t + 1);
    resumeAt.current = position;
  }, [mode, playback?.stream?.complete, roomMode, player]);

  // Open / reopen the media source (HLS master playlist, VOD, or progressive).
  const hlsMasterUrl = playback?.hls?.master_url ?? null;
  const streamReady = playback?.stream?.ready ?? false;
  const streamComplete = playback?.stream?.complete ?? false;
  const hasStream = playback?.stream != null;
  useEffect(() => {
    // Hold while media resolution or playback fetch is still in flight.
    if (mediaId == null && mediaResolve === "pending") return;
    if (mediaId != null && playbackStatus === "loading") return;

    setOpenedMode(null);
    const controller = new AbortController();
    let cancelled = false;

    void (async () => {
      try {
        const from = resumeAt.current;

        // Room mode: prefer unified HLS/VOD from `usePlayback` so rooms share
        // tracks & token refresh; fall back to legacy presigned URL when
        // `/playback` is unavailable for an older library file.
        if (roomMode) {
          const externalAudio = (playback?.audio_tracks ?? [])
            .filter((t) => isExternalAudioTrack(t) && Boolean(t.url))
            .map((t) => t.url as string);
          const externalSub = selectExternalSubUrls(playback?.subtitle_tracks ?? []);
          const roomHlsBitrate = resolveHlsBitrateForVariants(
            hlsQuality,
            playback?.hls?.variants,
          );

          if (hlsMasterUrl) {
            await progressiveStop().catch(() => {});
            await player.start(hlsMasterUrl, {
              startAt: from,
              externalAudioUrls: externalAudio,
              externalSubUrls: externalSub,
              hlsBitrate: roomHlsBitrate,
              preferSubsOff: true,
              maxSeekableSec: null,
            });
            setOpenedMode("vod");
            onOpenedRef.current?.({
              url: hlsMasterUrl,
              startAt: from,
              source: "hls",
              ...buildOpenMeta(hlsMasterUrl, playback),
            });
            return;
          }

          if (playback?.video?.url || playback?.stream?.complete) {
            const vodUrl =
              playback.video.url ||
              (await fetchFileUrl(fileId, controller.signal)).url;
            if (cancelled) return;
            await player.start(vodUrl, {
              startAt: from,
              externalAudioUrls: externalAudio,
              externalSubUrls: externalSub,
              preferSubsOff: externalSub.length > 0,
              maxSeekableSec: null,
            });
            setOpenedMode("vod");
            onOpenedRef.current?.({
              url: vodUrl,
              startAt: from,
              source: "vod",
              ...buildOpenMeta(vodUrl, playback),
            });
            return;
          }

          const file = await fetchFileUrl(fileId, controller.signal);
          if (cancelled) return;
          await player.start(file.url, {
            startAt: from,
            externalAudioUrls: externalAudio,
            externalSubUrls: externalSub,
            preferSubsOff: externalSub.length > 0,
          });
          setOpenedMode("vod");
          onOpenedRef.current?.({
            url: file.url,
            startAt: from,
            source: "vod",
            ...buildOpenMeta(file.url, playback),
          });
          return;
        }

        // Incomplete downloads must NEVER fall back to fetchFileUrl — the
        // final object does not exist yet (library still has status=pending).
        if (mediaId == null) {
          player.fail(
            "Не найден media id для файла — обновите библиотеку и повторите",
          );
          return;
        }

        const externalAudio = (playback?.audio_tracks ?? [])
          .filter((t) => isExternalAudioTrack(t) && t.url)
          .map((t) => t.url as string);
        const externalSub = selectExternalSubUrls(playback?.subtitle_tracks ?? []);

        // Unified HLS master playlist (issue #89): opens directly in libmpv
        // with ABR or manual `hls-bitrate`, external audio/sub via node arrays,
        // and server scrub-preview atlas attached via `OpenInfo`.
        if (hlsMasterUrl) {
          const effectiveHlsBitrate = resolveHlsBitrateForVariants(
            hlsQuality,
            playback?.hls?.variants,
          );
          openedAsProgressiveRef.current = false;
          await progressiveStop().catch(() => {});
          if (cancelled) return;
          await player.start(hlsMasterUrl, {
            startAt: from,
            externalAudioUrls: externalAudio,
            externalSubUrls: externalSub,
            hlsBitrate: effectiveHlsBitrate,
            preferSubsOff: true,
            maxSeekableSec: null,
          });
          setOpenedMode("vod");
          onOpenedRef.current?.({
            url: hlsMasterUrl,
            startAt: from,
            source: "hls",
            ...buildOpenMeta(hlsMasterUrl, playback),
          });
          return;
        }

        /** Classic VOD via the final object (`GET /api/files/{id}/url`). */
        const startVod = async (externalAudioUrls: string[], url?: string) => {
          openedAsProgressiveRef.current = false;
          await progressiveStop().catch(() => {});
          const mediaUrl =
            url || (await fetchFileUrl(fileId, controller.signal)).url;
          if (cancelled) return;
          await player.start(mediaUrl, {
            startAt: from,
            externalAudioUrls: externalAudioUrls,
            externalSubUrls: externalSub,
            preferSubsOff: externalSub.length > 0,
            maxSeekableSec: null,
          });
          setOpenedMode("vod");
          onOpenedRef.current?.({
            url: mediaUrl,
            startAt: from,
            source: "vod",
            ...buildOpenMeta(mediaUrl, playback),
          });
        };

        // Playback API missing / 404 — legacy library rows, or media without
        // MediaEpisode. Fall back to the uploaded final object (VOD).
        if (!playback) {
          if (playbackStatus === "error") {
            try {
              await startVod([]);
              return;
            } catch (cause) {
              if (cancelled) return;
              if (cause instanceof ApiError && cause.status === 404) {
                player.wait(
                  "Файл ещё готовится — состояние загрузки появится чуть позже",
                );
              } else {
                const message =
                  cause instanceof Error && cause.message
                    ? cause.message
                    : "Не удалось получить ссылку на файл";
                player.fail(message);
              }
              return;
            }
          }
          player.wait("Ожидаем данные playback…");
          return;
        }

        // Complete VOD (includes legacy uploaded files synthesized by API).
        if (playback.stream?.complete || playback.video.url) {
          await startVod(externalAudio, playback.video.url);
          return;
        }

        if (!playback.stream) {
          try {
            await startVod(externalAudio);
            return;
          } catch {
            if (cancelled) return;
            player.wait(
              "Готовим первые сегменты — воркер ещё не передал stream-прогресс",
            );
            return;
          }
        }

        if (!playback.stream.ready) {
          try {
            await startVod(externalAudio);
            return;
          } catch {
            if (cancelled) return;
            const down = Math.round(playback.stream.percent_downloaded ?? 0);
            const seekable = Math.round(playback.stream.percent_seekable ?? 0);
            player.wait(
              `Загрузка ещё не началась — нет доступных сегментов (API: скачано ${down}%, доступно ${seekable}%)`,
            );
            return;
          }
        }

        if (!canPlayRef.current) {
          player.wait("Файл ещё загружается — основное видео недоступно");
          return;
        }

        // Progressive: local range source clipped to max_seekable_bytes.
        const sizeBytes = playback.stream.size_bytes || playback.video.size_bytes;
        const localUrl = await progressiveStart({
          sizeBytes,
          maxSeekableBytes: playback.stream.max_seekable_bytes,
          segments: playback.stream.segments,
        });
        if (cancelled) return;
        openedAsProgressiveRef.current = true;
        await player.start(localUrl, {
          startAt: from,
          externalAudioUrls: externalAudio,
          externalSubUrls: externalSub,
          preferSubsOff: externalSub.length > 0,
          maxSeekableSec: limitRef.current.maxSeekableSec,
        });
        setOpenedMode("progressive");
        onOpenedRef.current?.({
          url: localUrl,
          startAt: from,
          source: "progressive",
          ...buildOpenMeta(localUrl, playback),
        });
      } catch (cause) {
        if (cancelled) return;
        const message =
          cause instanceof Error && cause.message
            ? cause.message
            : "Не удалось открыть файл";
        player.fail(message);
      }
    })();

    return () => {
      cancelled = true;
      controller.abort();
    };
    // Re-open on retry / playback readiness transitions.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [
    targetKey,
    openToken,
    roomMode,
    mediaId,
    mediaResolve,
    playbackStatus,
    hlsMasterUrl,
    hasStream,
    streamReady,
    streamComplete,
  ]);

  const retryOpen = useCallback(() => {
    setOpenToken((token) => token + 1);
  }, []);

  const resetForEpisodeSwitch = useCallback(() => {
    void progressiveStop().catch(() => {});
    openedAsProgressiveRef.current = false;
    resumeAt.current = null;
  }, []);

  return {
    openedMode,
    retryOpen,
    resetForEpisodeSwitch,
    openedAsProgressiveRef,
  };
}
