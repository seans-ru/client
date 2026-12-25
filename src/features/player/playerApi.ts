/**
 * Thin invoke wrappers over the Rust `player` commands (M7).
 * Local-only: media URLs come from `fetchFileUrl` (presigned); no DLL fetch here.
 */

import { invoke } from "@tauri-apps/api/core";
import type { PlayerSnapshot, PlayerTrack } from "./playerTypes";

/**
 * `invoke` wrapper: Tauri rejects with the raw Rust `Err(String)` payload (a
 * plain string), so callers checking `cause instanceof Error` silently replace
 * real diagnostics («Не найден libmpv-2.dll…») with a generic message (#87).
 * Normalize every rejection into an `Error` carrying the real text.
 */
async function cmd<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  try {
    return await invoke<T>(command, args);
  } catch (cause) {
    if (cause instanceof Error) throw cause;
    const message =
      typeof cause === "string" && cause.trim().length > 0
        ? cause
        : `Команда ${command} не выполнена`;
    throw new Error(message);
  }
}

export type OpenPlayerHlsOptions = {
  /** `"no"` (ABR) | `"max"` | `"min"` | positive integer bps string. */
  hlsBitrate?: string;
  /** External subtitle URLs (`.ass`/`.ssa`/`.srt`/`.vtt`). */
  externalSubUrls?: string[];
  /** Set `sub-auto=no` so mpv waits for explicit subtitle selection. */
  preferSubsOff?: boolean;
};

export type OpenPlayerOptions = {
  /** Resume position in seconds (M9 history hook). */
  startAt?: number | null;
  /** Optional HWND override; omit to use the main window child host. */
  hwndHint?: number | null;
  /** External audio files for non-embedded tracks (ac3/m4a). */
  externalAudioUrls?: string[];
  /** Progressive seek ceiling in seconds; `null` = unrestricted VOD. */
  maxSeekableSec?: number | null;
  /** HLS bitrate cap and external subtitle options. */
  hlsOptions?: OpenPlayerHlsOptions;
};

export type ReloadPlayerOptions = {
  /** Resume position in seconds for seamless token-refresh reload. */
  startAt?: number | null;
  /** External audio files for non-embedded tracks. */
  externalAudioUrls?: string[];
  /** External subtitle files for non-embedded tracks. */
  externalSubUrls?: string[];
  /** HLS bitrate selection to preserve across reload. */
  hlsBitrate?: string | null;
  /** Preserve pause state across reload. */
  pause?: boolean;
};

/**
 * Start playback of a presigned media URL, HLS master playlist, or progressive
 * local source in the embedded libmpv surface.
 */
export async function openPlayerUrl(
  url: string,
  options: OpenPlayerOptions = {},
): Promise<void> {
  const hls = options.hlsOptions;
  const hasHls = Boolean(
    hls &&
      (hls.hlsBitrate !== undefined ||
        (hls.externalSubUrls && hls.externalSubUrls.length > 0) ||
        hls.preferSubsOff !== undefined),
  );
  await cmd("player_open", {
    url,
    startAt: options.startAt ?? null,
    hwndHint: options.hwndHint ?? null,
    externalAudioUrls: options.externalAudioUrls ?? [],
    maxSeekableSec: options.maxSeekableSec ?? null,
    hlsOptions: hasHls
      ? {
          hlsBitrate: hls?.hlsBitrate ?? null,
          externalSubUrls: hls?.externalSubUrls ?? [],
          preferSubsOff: hls?.preferSubsOff ?? null,
        }
      : null,
  });
}

/**
 * Seamless in-place reload (`loadfile replace` at `startAt`) without destroying
 * the mpv handle, GL context, FBO, or loopback frame stream.
 */
export async function playerReload(
  url: string,
  options: ReloadPlayerOptions = {},
): Promise<void> {
  await cmd("player_reload", {
    url,
    startAt: options.startAt ?? null,
    externalAudioUrls: options.externalAudioUrls ?? [],
    externalSubUrls: options.externalSubUrls ?? [],
    hlsBitrate: options.hlsBitrate ?? null,
    pause: options.pause ?? false,
  });
}

/** Set HLS bitrate selection (`"no"`, `"max"`, `"min"`, or positive bps). */
export async function playerSetHlsBitrate(bitrate: string): Promise<void> {
  await cmd("player_set_hls_bitrate", { bitrate });
}

/** Dynamically attach an external subtitle track (`.ass`/`.ssa`/`.srt`/`.vtt`). */
export async function playerAddSubtitle(
  url: string,
  options: { title?: string; lang?: string; select?: boolean } = {},
): Promise<void> {
  await cmd("player_add_subtitle", {
    url,
    title: options.title ?? null,
    lang: options.lang ?? null,
    select: options.select ?? true,
  });
}

/** Dynamically attach an external audio track (`.ac3`/`.m4a`/`.aac`). */
export async function playerAddAudio(
  url: string,
  options: { title?: string; lang?: string; select?: boolean } = {},
): Promise<void> {
  await cmd("player_add_audio", {
    url,
    title: options.title ?? null,
    lang: options.lang ?? null,
    select: options.select ?? false,
  });
}

/**
 * Ensure libmpv-2.dll is available (downloads to LOCALAPPDATA on first use).
 * Emits `player://libmpv-download` progress events while fetching.
 */
export async function playerEnsureLibmpv(): Promise<void> {
  await cmd("player_ensure_libmpv");
}

/** Payload of `player://libmpv-download` while the DLL archive streams in. */
export type LibmpvDownloadProgress = {
  downloaded: number;
  total: number | null;
};

export const LIBMPV_DOWNLOAD_EVENT = "player://libmpv-download";

export async function playerPlay(): Promise<void> {
  await cmd("player_play");
}

export async function playerPause(): Promise<void> {
  await cmd("player_pause");
}

export async function playerTogglePause(): Promise<void> {
  await cmd("player_toggle_pause");
}

/** Absolute seek to `seconds` (Rust clamps to duration). */
export async function playerSeek(seconds: number): Promise<void> {
  await cmd("player_seek", { seconds });
}

/** Playback speed, clamped 0.25–2.0 on the Rust side as well. */
export async function playerSetSpeed(speed: number): Promise<void> {
  await cmd("player_set_speed", { speed });
}

export async function playerSetVolume(volume: number): Promise<void> {
  await cmd("player_set_volume", { volume });
}

export async function playerSetMute(mute: boolean): Promise<void> {
  await cmd("player_set_mute", { mute });
}

/** Audio track id; `<= 0` disables audio. */
export async function playerSetAudioTrack(id: number): Promise<void> {
  await cmd("player_set_audio_track", { id });
}

/** Subtitle track id; `null` / `<= 0` turns subtitles off. */
export async function playerSetSubtitleTrack(id: number | null): Promise<void> {
  await cmd("player_set_subtitle_track", { id });
}

export async function playerListTracks(): Promise<PlayerTrack[]> {
  return cmd<PlayerTrack[]>("player_list_tracks");
}

export async function playerSetFullscreen(enabled: boolean): Promise<void> {
  await cmd("player_set_fullscreen", { enabled });
}

export async function playerToggleFullscreen(): Promise<void> {
  await cmd("player_toggle_fullscreen");
}

export async function playerGetState(): Promise<PlayerSnapshot> {
  return cmd<PlayerSnapshot>("player_get_state");
}

/** Release libmpv + host window (route leave / window close). */
export async function playerDestroy(): Promise<void> {
  await cmd("player_destroy");
}

/** Client-relative video area rectangle in physical pixels (DOM measure). */
export type VideoRect = {
  x: number;
  y: number;
  width: number;
  height: number;
};

/**
 * Size the mpv child window. With `rect` the host matches the HTML video area
 * exactly (sidecar and control strip stay visible); without it the Rust side
 * re-applies the last known rect after a window resize / fullscreen toggle.
 */
export async function playerSyncSize(rect?: VideoRect | null): Promise<void> {
  await cmd("player_sync_size", { rect: rect ?? null });
}

/** Loopback URL of the raw RGBA frame stream (`http://127.0.0.1:<port>/frames`). */
export async function playerFramesUrl(): Promise<string> {
  return cmd<string>("player_frames_url");
}
