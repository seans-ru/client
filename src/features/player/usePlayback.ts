/**
 * Playback poller (progressive + VOD). Fetches `GET /api/media/{id}/playback`
 * every 5–10 s while the file is incomplete, exposes seek limits, dual
 * progress, audio tracks, and series catalog. No DOM / mpv — pure state.
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { fetchMediaEpisodes, fetchPlayback } from "../../api/endpoints";
import type {
  PlaybackAudioTrack,
  PlaybackCatalog,
  PlaybackEpisode,
  PlaybackResponse,
  PlaybackSubtitleTrack,
} from "../../api/playback";
import type { ApiId } from "../../api/types";
import {
  audioPrefKey,
  classifyAudioKind,
  formatPlaybackAudioLabel,
  loadAudioPreference,
  loadAudioRuleKind,
  migrateAudioPreference,
  noteAudioPick,
  resolvePreferredAudioTrack,
  saveAudioPreference,
  type AudioRuleKind,
} from "./audioTrackHelpers";
import {
  catalogEpisodes,
  catalogSeasonGroups,
  findCurrentEpisode,
  isEpisodePlayable,
  isSeriesCatalog,
  mediaEpisodesToCatalog,
} from "./episodeHelpers";
import {
  resolveDownloadProgress,
  resolvePlaybackMode,
  seekLimitFromPlayback,
  type DownloadProgress,
  type PlaybackMode,
  type SeekLimit,
} from "./progressiveHelpers";

/** Poll cadence while `stream.complete` is false (contract: 5–10 s). */
export const PLAYBACK_POLL_MS = 7000;

export type PlaybackAudioOption = {
  track: PlaybackAudioTrack;
  label: string;
  embedded: boolean;
};

export type UsePlaybackState = {
  status: "loading" | "ready" | "error";
  error: string | null;
  playback: PlaybackResponse | null;
  mode: PlaybackMode;
  limit: SeekLimit;
  progress: DownloadProgress;
  audioOptions: PlaybackAudioOption[];
  selectedAudio: PlaybackAudioTrack | null;
  selectedAudioId: string | null;
  subtitleTracks: PlaybackSubtitleTrack[];
  episodes: PlaybackEpisode[];
  seasonGroups: ReturnType<typeof catalogSeasonGroups>;
  currentEpisode: PlaybackEpisode | null;
  isSeries: boolean;
  /** False when the current unit has no primary video yet. */
  canPlay: boolean;
  /** Set audio track id and persist it on the media item / episode. */
  selectAudio: (trackId: string | number) => void;
  /** Force a playback refetch (retry / after episode change). */
  reload: () => void;
  /** Imperative refetch returning the latest playback snapshot (for 403 / atlas refresh). */
  refreshPlayback: () => Promise<PlaybackResponse | null>;
};

/**
 * Load + poll playback for a media item (optionally a specific series episode).
 * Works for public HLS catalog titles and `roomMode` as well as legacy rows.
 */
export function usePlayback(
  mediaId: string | number | null,
  fileId: string | number | null,
  options: {
    enabled?: boolean;
    roomMode?: boolean;
    episodeId?: string | null;
    assetId?: string | null;
    season?: number | null;
    episode?: number | null;
  } = {},
): UsePlaybackState {
  const enabled = options.enabled !== false && mediaId != null;
  const roomMode = options.roomMode === true;
  const episodeId = options.episodeId ?? null;
  const assetId = options.assetId ?? null;
  const season = options.season ?? null;
  const episode = options.episode ?? null;
  const [playback, setPlayback] = useState<PlaybackResponse | null>(null);
  const [status, setStatus] = useState<"loading" | "ready" | "error">(
    "loading",
  );
  const [error, setError] = useState<string | null>(null);
  const [reloadToken, setReloadToken] = useState(0);
  const [selectedAudioId, setSelectedAudioId] = useState<string | null>(null);
  /** Track picked explicitly in this session (issue #9: wins over rules). */
  const [explicitAudioId, setExplicitAudioId] = useState<string | null>(null);
  /** User rule from `seans.audio.rule` (issue #9), loaded per unit change. */
  const [ruleKind, setRuleKind] = useState<AudioRuleKind | null>(null);
  /** Series list from `GET /api/media/{id}/episodes` when playback omits `catalog`. */
  const [episodesCatalog, setEpisodesCatalog] =
    useState<PlaybackCatalog | null>(null);
  const playbackRef = useRef<PlaybackResponse | null>(null);
  playbackRef.current = playback;

  const mediaKey = mediaId == null ? "" : String(mediaId);
  const fileKey = fileId == null ? "" : String(fileId);
  const activeEpisodeId = playback?.episode_id ?? episodeId;

  // Load saved preference when the playable unit changes (read-through migration).
  useEffect(() => {
    if (!mediaKey) {
      setSelectedAudioId(null);
      setExplicitAudioId(null);
      setRuleKind(null);
      return;
    }
    const legacyKeys: string[] = [];
    if (fileKey) {
      legacyKeys.push(
        audioPrefKey({ kind: "episode", mediaId: mediaKey, fileId: fileKey }),
      );
    }
    const canonicalKey = activeEpisodeId
      ? audioPrefKey({ kind: "episode", mediaId: mediaKey, episodeId: activeEpisodeId })
      : fileKey
        ? audioPrefKey({ kind: "episode", mediaId: mediaKey, fileId: fileKey })
        : audioPrefKey({ kind: "movie", mediaId: mediaKey });
    const saved =
      migrateAudioPreference(canonicalKey, legacyKeys) ??
      loadAudioPreference(audioPrefKey({ kind: "movie", mediaId: mediaKey }));
    setSelectedAudioId(saved);
    setExplicitAudioId(null);
    setRuleKind(loadAudioRuleKind());
  }, [mediaKey, fileKey, activeEpisodeId]);

  const fetchOnce = useCallback(
    async (signal?: AbortSignal): Promise<PlaybackResponse | null> => {
      if (!enabled) return null;
      try {
        const next = await fetchPlayback(mediaId as ApiId, {
          episodeId,
          assetId,
          season,
          episode,
          signal,
        });
        if (signal?.aborted) return null;
        setPlayback(next);
        setStatus("ready");
        setError(null);
        return next;
      } catch (cause) {
        if (signal?.aborted) return null;
        const message =
          cause instanceof Error && cause.message
            ? cause.message
            : "Не удалось загрузить состояние загрузки";
        if (playbackRef.current) {
          return null;
        }
        setError(message);
        setStatus("error");
        return null;
      }
    },
    [enabled, mediaId, episodeId, assetId, season, episode],
  );

  // Initial load + reload token.
  useEffect(() => {
    if (!enabled) {
      setPlayback(null);
      setStatus("loading");
      return;
    }
    const controller = new AbortController();
    setStatus((s) => (s === "ready" ? s : "loading"));
    void fetchOnce(controller.signal);
    return () => controller.abort();
  }, [enabled, mediaKey, fileKey, episodeId, assetId, season, episode, reloadToken, fetchOnce]);

  // Series episode list (GET /api/media/{id}/episodes) when playback omits `catalog`.
  useEffect(() => {
    if (!enabled || roomMode) {
      if (roomMode) setEpisodesCatalog(null);
      return;
    }
    const controller = new AbortController();
    let cancelled = false;
    void (async () => {
      try {
        const payload = await fetchMediaEpisodes(mediaId as ApiId, {
          signal: controller.signal,
        });
        if (cancelled || controller.signal.aborted) return;
        setEpisodesCatalog(mediaEpisodesToCatalog(payload));
      } catch {
        if (!cancelled) setEpisodesCatalog(null);
      }
    })();
    return () => {
      cancelled = true;
      controller.abort();
    };
  }, [enabled, roomMode, mediaKey, reloadToken]);

  // Poll while incomplete (5–10 s cadence); skipped for HLS, complete VOD, and rooms.
  useEffect(() => {
    if (!enabled || roomMode || !playback) return;
    if (playback.hls?.master_url || playback.stream?.complete) return;
    let cancelled = false;
    let controller: AbortController | null = null;
    let timer: ReturnType<typeof setTimeout> | null = null;

    const tick = () => {
      if (cancelled) return;
      controller?.abort();
      controller = new AbortController();
      void fetchOnce(controller.signal).finally(() => {
        if (cancelled) return;
        timer = setTimeout(tick, PLAYBACK_POLL_MS);
      });
    };

    timer = setTimeout(tick, PLAYBACK_POLL_MS);
    return () => {
      cancelled = true;
      if (timer) clearTimeout(timer);
      controller?.abort();
    };
  }, [enabled, roomMode, playback, fetchOnce]);

  const mode = useMemo(
    () =>
      resolvePlaybackMode(
        playback?.stream ?? null,
        playback?.video ?? null,
        playback?.hls ?? null,
      ),
    [playback],
  );

  const limit = useMemo(
    () =>
      seekLimitFromPlayback(
        playback?.stream ?? null,
        playback?.video ?? null,
        playback?.hls ?? null,
      ),
    [playback],
  );

  const progress = useMemo(
    () => resolveDownloadProgress(playback?.stream ?? null),
    [playback],
  );

  /** Prefer playback.catalog; fall back to GET /api/media/{id}/episodes. */
  const catalog = useMemo<PlaybackCatalog | null>(
    () => playback?.catalog ?? episodesCatalog,
    [playback, episodesCatalog],
  );

  const matchedEpisode = useMemo(
    () =>
      playback
        ? findCurrentEpisode(catalog, {
            episodeId: playback.episode_id ?? episodeId,
            fileId: playback.file_id,
            season: playback.season ?? season,
            episode: playback.episode ?? episode,
          })
        : null,
    [playback, catalog, episodeId, season, episode],
  );

  const audioTracks = useMemo(() => {
    return matchedEpisode?.audio_tracks?.length
      ? matchedEpisode.audio_tracks
      : (playback?.audio_tracks ?? []);
  }, [playback, matchedEpisode]);

  const audioOptions = useMemo<PlaybackAudioOption[]>(
    () =>
      audioTracks.map((track) => ({
        track,
        label: formatPlaybackAudioLabel(track),
        embedded: track.embedded !== false,
      })),
    [audioTracks],
  );

  const selectedAudio = useMemo(() => {
    return resolvePreferredAudioTrack(audioTracks, {
      preferredId: explicitAudioId,
      savedId: selectedAudioId,
      rule: ruleKind,
    });
  }, [audioTracks, selectedAudioId, explicitAudioId, ruleKind]);

  const selectAudio = useCallback(
    (trackId: string | number) => {
      const id = String(trackId);
      setSelectedAudioId(id);
      setExplicitAudioId(id);
      if (!mediaKey) return;
      if (activeEpisodeId) {
        saveAudioPreference(
          audioPrefKey({
            kind: "episode",
            mediaId: mediaKey,
            episodeId: activeEpisodeId,
          }),
          trackId,
        );
      } else if (fileKey) {
        saveAudioPreference(
          audioPrefKey({
            kind: "episode",
            mediaId: mediaKey,
            fileId: fileKey,
          }),
          trackId,
        );
      }
      saveAudioPreference(
        audioPrefKey({ kind: "movie", mediaId: mediaKey }),
        trackId,
      );
      const picked = audioTracks.find((t) => String(t.id) === id) ?? null;
      if (picked) noteAudioPick(mediaKey, classifyAudioKind(picked));
    },
    [mediaKey, activeEpisodeId, fileKey, audioTracks],
  );

  const episodes = useMemo(() => catalogEpisodes(catalog), [catalog]);
  const seasonGroups = useMemo(() => catalogSeasonGroups(catalog), [catalog]);
  const currentEpisode = matchedEpisode;

  const canPlay = useMemo(() => {
    if (!playback) return false;
    if (currentEpisode && !isEpisodePlayable(currentEpisode)) return false;
    if (playback.video.primary === false) return false;
    // HLS master playlist is always immediately playable with full VOD seek.
    if (playback.hls?.master_url) return true;
    if (playback.stream?.complete || playback.video.url) return true;
    if (playback.stream?.ready) return true;
    return playback.stream == null;
  }, [playback, currentEpisode]);

  const refreshPlayback = useCallback(() => fetchOnce(), [fetchOnce]);

  return {
    status,
    error,
    playback,
    mode,
    limit,
    progress,
    audioOptions,
    selectedAudio,
    selectedAudioId: selectedAudio?.id != null ? String(selectedAudio.id) : null,
    subtitleTracks: playback?.subtitle_tracks ?? [],
    episodes,
    seasonGroups,
    currentEpisode,
    isSeries: isSeriesCatalog(catalog),
    canPlay,
    selectAudio,
    reload: () => setReloadToken((t) => t + 1),
    refreshPlayback,
  };
}
