import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { ReactNode } from "react";
import type {
  PlaybackEpisode,
  PlaybackSubtitleTrack,
} from "../api/playback";
import type { ApiId } from "../api/types";
import { useDiscordRpc } from "../features/discord";
import type { DiscordRoomInfo } from "../features/discord";
import { useTheIntroDb } from "../features/theintrodb";
import {
  findHlsVariantByKey,
  loadHlsQuality,
  resolveHlsBitrateForVariants,
  resolveMpvAudioTrackId,
  resolveMpvSubtitleTrackId,
  saveHlsQuality,
} from "../features/player/audioTrackHelpers";
import { SCRUB_ATLAS_EXPIRED_EVENT } from "../features/player/extensions/scrubPreview";
import type { ExtensionRuntime } from "../features/player/extensions/registry";
import { PlayerSlotsProvider } from "../features/player/extensions/slots";
import { PlayerSurface, usePlayer } from "../features/player";
import {
  consumePlayerContext,
  openPlayerTarget,
  type PlayerNavContext,
} from "../features/player/playerNav";
import type {
  RoomTransport,
  RoomTransportAction,
} from "../features/player/useGuardedTransport";
import { useGuardedTransport } from "../features/player/useGuardedTransport";
import { useHlsUrlRefresh } from "../features/player/useHlsUrlRefresh";
import { useMediaLookup } from "../features/player/useMediaLookup";
import { usePlayback } from "../features/player/usePlayback";
import { usePlayerExtensions } from "../features/player/usePlayerExtensions";
import { usePlayerOpener } from "../features/player/usePlayerOpener";
import { useProgressiveGuard } from "../features/player/useProgressiveGuard";
import "../features/player/player.css";

export type { RoomTransport, RoomTransportAction };

/**
 * Player screen (M7–M10 + issue #89 unified HLS & Common Catalog).
 *
 * Flow:
 * 1. Parse route (`#/player/episode/:id`, `#/player/source/:id`, or legacy
 *    `#/player/:fileId`) and resolve `{mediaId, episodeId, sourceId}` without
 *    depending on `GET /api/library`.
 * 2. Load `GET /api/media/{id}/playback` (including in `roomMode`) → HLS
 *    master playlist, VOD, or progressive stream.
 * 3. Match API audio & subtitle tracks to real mpv `track.id` strictly after
 *    `file_loaded` (never sending `aid=0` / mute on miss).
 * 4. Refresh expired `?st=` / S3 presigned URLs via `player://url-expired` →
 *    `POST /api/media/{id}/hls/refresh-token` → seamless `player_reload`.
 */
export function PlayerScreen({
  fileId,
  routeKind = "legacy",
  initialMediaId = null,
  initialSeason = null,
  initialEpisode = null,
  startAt,
  roomMode = false,
  onTransport,
  transportRef,
  sidecarExtra,
  room,
}: {
  fileId: string;
  routeKind?: "episode" | "source" | "legacy";
  initialMediaId?: ApiId | null;
  initialSeason?: number | null;
  initialEpisode?: number | null;
  startAt?: number | null;
  /** Room playback (M10): skip history resume + progress tracking. */
  roomMode?: boolean;
  /** Room (M10): local play/pause/seek — host broadcasts these over WS. */
  onTransport?: (action: RoomTransportAction, position: number) => void;
  /** Room (M10): player transport for heartbeats and guest remote apply. */
  transportRef?: { current: RoomTransport | null };
  /** Extra sidecar content (room members / actions). */
  sidecarExtra?: ReactNode;
  /** Discord RPC: room party (code + member count) for the Join button. */
  room?: DiscordRoomInfo | null;
}) {
  const player = usePlayer();
  const [hlsQuality, setHlsQuality] = useState<string>(() => loadHlsQuality());
  const [selectedSubtitleId, setSelectedSubtitleId] = useState<string | null>(null);

  // Consume stashed sessionStorage context once per route key so HLS targets
  // open immediately without `/api/catalog/resolve` or `/api/library`.
  const routeKey = `${routeKind}:${fileId}`;
  const navCtxRef = useRef<{ key: string; ctx: PlayerNavContext | null }>({
    key: "",
    ctx: null,
  });
  if (navCtxRef.current.key !== routeKey) {
    navCtxRef.current = {
      key: routeKey,
      ctx:
        !roomMode && initialMediaId == null
          ? consumePlayerContext()
          : initialMediaId != null
            ? {
                mediaId: String(initialMediaId),
                season: initialSeason,
                episode: initialEpisode,
                startAt: startAt ?? null,
              }
            : null,
    };
  }
  const navCtx = navCtxRef.current.ctx;

  const activeRoute = useMemo(
    () => ({ kind: routeKind, id: fileId } as const),
    [routeKind, fileId],
  );

  const {
    mediaId,
    episodeId,
    sourceId,
    legacyFileId,
    episodeCtx,
    status: mediaResolve,
    setEpisodeCtx,
  } = useMediaLookup(activeRoute, null, navCtx);

  // Decoupled TheIntroDB: passes `{mediaId, season, episode}` directly (no `/api/library`).
  const intro = useTheIntroDb(legacyFileId ?? fileId, {
    mediaId,
    season: episodeCtx.season,
    episode: episodeCtx.episode,
  });

  // Enable `usePlayback` in `roomMode` too — only history tracking stays off.
  const playbackState = usePlayback(mediaId, legacyFileId ?? fileId, {
    enabled: mediaId != null,
    roomMode,
    episodeId,
    assetId: sourceId,
    season: episodeCtx.season,
    episode: episodeCtx.episode,
  });
  const {
    mode,
    limit,
    progress,
    playback,
    audioOptions,
    selectedAudio,
    selectedAudioId,
    subtitleTracks,
    seasonGroups,
    canPlay,
    selectAudio,
    refreshPlayback,
  } = playbackState;

  const effectiveEpisodeId = episodeId ?? playback?.episode_id ?? null;
  const effectiveSourceId =
    sourceId ?? playback?.source_id ?? playback?.asset_id ?? playback?.hls?.asset_id ?? null;
  const effectiveMediaId = playback?.media_id ?? mediaId;

  // Discord Rich Presence: Listening activity with progress + poster; in room
  // mode also a party and the «Присоединиться» button.
  useDiscordRpc({
    mediaId: effectiveMediaId,
    title: playback?.title ?? null,
    season: playback?.season ?? episodeCtx.season,
    episode: playback?.episode ?? episodeCtx.episode,
    positionSec: player.snapshot.position,
    durationSec: player.snapshot.duration,
    paused: player.snapshot.pause,
    active: player.snapshot.file_loaded,
    room: room ?? null,
  });

  // Populated below once the guarded transport exists (see onOpened).
  const extRuntimeRef = useRef<ExtensionRuntime | null>(null);

  const {
    openedMode,
    retryOpen,
    resetForEpisodeSwitch,
    openedAsProgressiveRef,
  } = usePlayerOpener({
    player,
    fileId: legacyFileId ?? fileId,
    episodeId: effectiveEpisodeId,
    sourceId: effectiveSourceId,
    hlsQuality,
    startAt,
    roomMode,
    mediaId,
    mediaResolve,
    playback,
    playbackStatus: playbackState.status,
    canPlay,
    mode,
    limit,
    onOpened: (info) => {
      setSelectedSubtitleId(null);
      extRuntimeRef.current?.notifyOpen(info);
    },
  });

  // What the player actually runs as (overrides a stale stream snapshot).
  const effectiveMode = openedMode ?? mode;

  const { waitingAtEdge } = useProgressiveGuard({
    player,
    roomMode,
    effectiveMode,
    limit,
    playback,
    openedAsProgressiveRef,
  });

  const [blockedToastToken, setBlockedToastToken] = useState(0);
  const onBlockedSeek = useCallback(() => {
    setBlockedToastToken((t) => t + 1);
  }, []);

  const playerWithHistory = useGuardedTransport(player, {
    taskFileId: legacyFileId ?? null,
    episodeId: effectiveEpisodeId,
    sourceId: effectiveSourceId,
    mediaId: effectiveMediaId,
    historyEnabled: !roomMode,
    onTransport,
    transportRef,
    getSeekLimit: () => ({ mode: effectiveMode, limit }),
    onBlockedSeek,
  });

  // Extension runtime (spec: player-extensibility §S2.2/§S2.3) — one session,
  // disposed on unmount; slots render via PlayerSlotsProvider below.
  const extRuntime = usePlayerExtensions({
    transport: playerWithHistory,
    snapshot: player.snapshot,
  });
  extRuntimeRef.current = extRuntime;

  // Target switch closes the previous file for extensions.
  useEffect(() => {
    return () => {
      extRuntimeRef.current?.notifyClose();
    };
  }, [routeKey]);

  const playerRef = useRef(player);
  playerRef.current = player;
  const allAudioTracksRef = useRef(audioOptions);
  allAudioTracksRef.current = audioOptions;
  const subtitleTracksRef = useRef(subtitleTracks);
  subtitleTracksRef.current = subtitleTracks;

  /** Apply the preferred / selected playback audio track strictly via mpv track ids. */
  const applyAudioTrack = useCallback(
    (trackId?: string | number | null) => {
      const snap = playerRef.current.snapshot;
      // Never send `aid` before `file_loaded` or before mpv reports audio tracks.
      if (!snap.file_loaded) return;
      const mpvAudio = snap.tracks.filter((t) => t.kind === "audio" && t.id > 0);
      if (mpvAudio.length === 0) return;

      const options = allAudioTracksRef.current;
      if (!options || options.length === 0) return;
      const key = trackId == null ? null : String(trackId);
      const option =
        options.find((o) => String(o.track.id) === key) ??
        options.find((o) => String(o.track.id) === selectedAudioId) ??
        options[0];
      if (!option) return;

      const allApiTracks = options.map((o) => o.track);
      const mpvId = resolveMpvAudioTrackId(option.track, allApiTracks, mpvAudio);
      // Protective invariant: NEVER send `0` (`aid=no` / mute) on mismatch.
      if (mpvId != null && mpvId > 0) {
        const currentId = mpvAudio.find((t) => t.selected)?.id ?? null;
        if (currentId !== mpvId) {
          void playerRef.current.setAudioTrack(mpvId);
        }
      }
    },
    [selectedAudioId],
  );

  /** Apply a backend `PlaybackSubtitleTrack` via `resolveMpvSubtitleTrackId` (or `sub-add`). */
  const applySubtitleTrack = useCallback(
    (apiTrack: PlaybackSubtitleTrack | null) => {
      const snap = playerRef.current.snapshot;
      if (!snap.file_loaded) return;
      if (!apiTrack) {
        setSelectedSubtitleId(null);
        void playerRef.current.setSubtitleTrack(null);
        return;
      }
      const mpvSubs = snap.tracks.filter((t) => t.kind === "sub" && t.id > 0);
      const mpvId = resolveMpvSubtitleTrackId(
        apiTrack,
        subtitleTracksRef.current,
        mpvSubs,
      );
      setSelectedSubtitleId(String(apiTrack.id));
      if (mpvId != null && mpvId > 0) {
        void playerRef.current.setSubtitleTrack(mpvId);
      } else if (apiTrack.embedded === false && apiTrack.url) {
        void playerRef.current.addSubtitle(apiTrack.url, {
          title: apiTrack.title ?? apiTrack.label ?? "",
          lang: apiTrack.language,
          select: true,
        });
      }
    },
    [],
  );

  // Apply selected audio only once the file is loaded and mpv has audio tracks.
  const mpvAudioCount = player.snapshot.tracks.filter(
    (t) => t.kind === "audio",
  ).length;
  useEffect(() => {
    if (effectiveMode === "waiting" || !player.snapshot.file_loaded || mpvAudioCount === 0) {
      return;
    }
    applyAudioTrack(selectedAudioId);
  }, [
    selectedAudioId,
    player.snapshot.file_loaded,
    mpvAudioCount,
    effectiveMode,
    applyAudioTrack,
  ]);

  // Seamless HLS token/S3 URL refresh on HTTP 401/403 (`player://url-expired`).
  useHlsUrlRefresh({
    mediaId: effectiveMediaId,
    assetId: effectiveSourceId,
    episodeId: effectiveEpisodeId,
    season: playback?.season ?? episodeCtx.season,
    episode: playback?.episode ?? episodeCtx.episode,
    audioTracks: audioOptions.map((o) => o.track),
    subtitleTracks,
    snapshot: player.snapshot,
    reload: player.reload,
    onScrubPreview: (preview) => {
      extRuntimeRef.current?.notifyScrubPreview(preview);
    },
    onRestored: () => {
      applyAudioTrack(selectedAudioId);
      if (selectedSubtitleId) {
        const track = subtitleTracksRef.current.find(
          (s) => String(s.id) === selectedSubtitleId,
        );
        if (track) applySubtitleTrack(track);
      }
    },
    onExhausted: (message) => {
      player.fail(message);
    },
  });

  // Refresh expired server scrub-preview atlas URLs when scrubPreview reports 403.
  useEffect(() => {
    const onAtlasExpired = () => {
      void refreshPlayback().then((fresh) => {
        if (fresh?.scrub_preview) {
          extRuntimeRef.current?.notifyScrubPreview(fresh.scrub_preview);
        }
      });
    };
    window.addEventListener(SCRUB_ATLAS_EXPIRED_EVENT, onAtlasExpired);
    return () => window.removeEventListener(SCRUB_ATLAS_EXPIRED_EVENT, onAtlasExpired);
  }, [refreshPlayback]);

  const handleSetHlsBitrate = useCallback(
    (selection: string) => {
      const trimmed = String(selection ?? "").trim();
      if (!trimmed) return;
      const lower = trimmed.toLowerCase();
      const variants = playback?.hls?.variants;
      let storedPref = trimmed;
      let mpvBitrate = trimmed;
      if (lower === "max" || lower === "no") {
        storedPref = "max";
        mpvBitrate = "max";
      } else if (lower === "min") {
        storedPref = "min";
        mpvBitrate = "min";
      } else {
        const matched = findHlsVariantByKey(trimmed, variants);
        if (matched) {
          storedPref = matched.id || matched.label;
          mpvBitrate = matched.bandwidth > 0 ? String(matched.bandwidth) : "max";
        } else {
          mpvBitrate = resolveHlsBitrateForVariants(trimmed, variants);
        }
      }
      setHlsQuality(storedPref);
      saveHlsQuality(storedPref);
      void playerRef.current.setHlsBitrate(mpvBitrate);
    },
    [playback?.hls?.variants],
  );

  const handleSelectEpisode = useCallback(
    (episode: PlaybackEpisode) => {
      if (!episode.has_primary_video) return;
      resetForEpisodeSwitch();
      const targetEpId = episode.id != null ? String(episode.id) : null;
      if (targetEpId && targetEpId === effectiveEpisodeId) {
        setEpisodeCtx({ season: episode.season, episode: episode.episode });
        retryOpen();
        return;
      }
      openPlayerTarget({
        mediaId: effectiveMediaId,
        episodeId: targetEpId,
        legacyFileId: legacyFileId,
        season: episode.season,
        episode: episode.episode,
      });
    },
    [
      effectiveMediaId,
      effectiveEpisodeId,
      legacyFileId,
      resetForEpisodeSwitch,
      retryOpen,
      setEpisodeCtx,
    ],
  );

  return (
    <section className="app-fullbleed player-screen">
      <PlayerSlotsProvider runtime={extRuntime}>
        <PlayerSurface
          player={{
            ...playerWithHistory,
            retry: () => {
              playbackState.reload();
              retryOpen();
            },
          }}
          segments={intro.segments}
          mediaId={intro.context?.mediaId ?? effectiveMediaId}
          alreadyReviewed={Boolean(intro.context?.alreadyReviewed)}
          mode={effectiveMode}
          progress={progress}
          limit={limit}
          blockedToastToken={blockedToastToken}
          onBlockedSeek={onBlockedSeek}
          audioOptions={audioOptions}
          selectedAudioId={selectedAudio?.id != null ? String(selectedAudio.id) : selectedAudioId}
          onSelectAudio={(trackId) => {
            selectAudio(trackId);
            applyAudioTrack(trackId);
          }}
          subtitleTracks={subtitleTracks}
          selectedSubtitleId={selectedSubtitleId}
          onSelectSubtitleTrack={applySubtitleTrack}
          hlsVariants={playback?.hls?.variants}
          hlsBitrate={hlsQuality}
          onSetHlsBitrate={handleSetHlsBitrate}
          seasonGroups={
            seasonGroups.length > 0 ? seasonGroups : undefined
          }
          currentFileId={effectiveEpisodeId ?? fileId}
          onSelectEpisode={handleSelectEpisode}
          waitingAtEdge={waitingAtEdge}
          sidecarExtra={sidecarExtra}
        />
      </PlayerSlotsProvider>
    </section>
  );
}

export { openPlayer as openPlayerRoute } from "../features/player";
