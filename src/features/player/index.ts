/**
 * Player feature barrel (M7). Pure helpers live in `playerHelpers` (unit-tested).
 */

export { PlayerSurface } from "./PlayerSurface";
export { PlayerControls } from "./PlayerControls";
export {
  applySeekDelta,
  clampSeek,
  clampSpeed,
  formatHwdec,
  formatTime,
  formatTrackId,
  formatTrackLabel,
  MAX_SPEED,
  MIN_SPEED,
  parseTrackId,
  positionPercent,
  ratioToPosition,
  SEEK_STEP_SEC,
  SPEED_OPTIONS,
} from "./playerHelpers";
export {
  DEFAULT_SNAPSHOT,
  normalizeSnapshot,
  PLAYER_STATE_EVENT,
} from "./playerTypes";
export type { PlayerPhase, PlayerSnapshot, PlayerTrack } from "./playerTypes";
export {
  openPlayerUrl,
  playerAddAudio,
  playerAddSubtitle,
  playerDestroy,
  playerGetState,
  playerListTracks,
  playerPause,
  playerPlay,
  playerReload,
  playerSeek,
  playerSetAudioTrack,
  playerSetFullscreen,
  playerSetHlsBitrate,
  playerSetMute,
  playerSetSpeed,
  playerSetSubtitleTrack,
  playerSetVolume,
  playerSyncSize,
  playerToggleFullscreen,
  playerTogglePause,
} from "./playerApi";
export type {
  OpenPlayerHlsOptions,
  OpenPlayerOptions,
  ReloadPlayerOptions,
} from "./playerApi";
export {
  consumePlayerContext,
  consumeStartAt,
  openPlayer,
  openPlayerTarget,
  PLAYER_CTX_KEY,
  PLAYER_START_AT_KEY,
} from "./playerNav";
export type {
  OpenPlayerNavOptions,
  OpenPlayerTargetInput,
  PlayerNavContext,
} from "./playerNav";
export { usePlayer } from "./usePlayer";
export type { UsePlayerState } from "./usePlayer";
export { useHlsUrlRefresh, HlsRefreshController, MAX_HLS_REFRESH_ATTEMPTS } from "./useHlsUrlRefresh";
export { usePlayback, PLAYBACK_POLL_MS } from "./usePlayback";
export type { UsePlaybackState, PlaybackAudioOption } from "./usePlayback";
export {
  BUFFER_WAITING_LABEL,
  checkSeek,
  formatProgressLabels,
  formatSeekableUntil,
  resolveDownloadProgress,
  resolvePlaybackMode,
  resolveSeekLimit,
  SEEK_BLOCKED_TOAST,
  seekLimitFromPlayback,
  shouldAutoResumeAfterGrowth,
  shouldPauseAtSeekEdge,
} from "./progressiveHelpers";
export type {
  DownloadProgress,
  PlaybackMode,
  SeekDecision,
  SeekLimit,
} from "./progressiveHelpers";
export {
  formatPlaybackAudioLabel,
  migrateAudioPreference,
  normalizeIso639Lang,
  resolveMpvAudioTrackId,
  resolveMpvSubtitleTrackId,
  resolvePreferredAudioTrack,
  selectExternalSubUrls,
} from "./audioTrackHelpers";
export {
  findCurrentEpisode,
  formatEpisodeCode,
  formatEpisodePickerLabel,
  isEpisodePlayable,
  nextPlayableEpisodeForTarget,
} from "./episodeHelpers";
export {
  playerSetMaxSeekable,
  progressiveStart,
  progressiveStop,
  progressiveUpdate,
} from "./progressiveApi";
/* Extension surface (spec: docs/compose/spec/player-extensibility.md). */
export { usePlayerExtensions } from "./usePlayerExtensions";
export { PlayerSlot, PlayerSlotsProvider, useSlotEntries } from "./extensions/slots";
export { createExtensionRuntime } from "./extensions/registry";
export type {
  ExtensionRuntime,
  ExtensionRuntimeDeps,
  SlotEntry,
} from "./extensions/registry";
export { createFrameHub, downsampleRgb, frameHub } from "./extensions/frameHub";
export type { FrameHub } from "./extensions/frameHub";
export {
  createExtensionStorage,
  extensionStorageKey,
} from "./extensions/storage";
export {
  createMpvBridge,
  playerCommand,
  playerGetProperty,
  playerSetProperty,
  preparePropertyWrite,
} from "./bridge/mpvBridge";
export type {
  ExtensionStorage,
  ExtensionTransport,
  FrameSample,
  MpvBridge,
  OpenInfo,
  PlayerExtension,
  PlayerExtensionContext,
  PlayerUiSlot,
  Unsubscribe,
} from "./extensions/types";
export { PLAYER_EXTENSIONS } from "./extensions/examples";
export { useMediaLookup, resolveRouteTarget } from "./useMediaLookup";
export { usePlayerOpener } from "./usePlayerOpener";
export { useProgressiveGuard } from "./useProgressiveGuard";
export { useGuardedTransport } from "./useGuardedTransport";
export type {
  RoomTransport,
  RoomTransportAction,
} from "./useGuardedTransport";
