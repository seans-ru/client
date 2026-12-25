/**
 * Typed Tauri IPC wrappers & event subscriptions for `src-tauri/src/studio/`.
 *
 * Uses Rust-side `tauri-plugin-dialog` commands (`studio_pick_folder` / `studio_pick_files`)
 * and Tauri 2 `onDragDropEvent` so no extra npm packages are required.
 */

import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";

import type {
  ExistingCheckResponse,
  FfmpegDownloadProgress,
  FfmpegPaths,
  JobProgressEvent,
  EpisodeFinishedEvent,
  ProbeBatchResult,
  ProbeResult,
  ResumableJobInfo,
  ScanMode,
  ScanResult,
  StudioEnvironment,
  StudioJobSpec,
  StudioLogEvent,
} from "./types";

export const STUDIO_EVENTS = {
  ffmpegDownload: "studio://ffmpeg-download",
  jobProgress: "studio://job-progress",
  episodeFinished: "studio://episode-finished",
  log: "studio://log",
} as const;

export function isStudioAvailable(): boolean {
  return isTauri();
}

export async function checkStudioEnvironment(
  customPath?: string | null,
  runSmoke = true,
): Promise<StudioEnvironment> {
  return invoke<StudioEnvironment>("studio_check_environment", {
    customPath: customPath?.trim() || null,
    runSmoke,
  });
}

export async function ensureStudioFfmpeg(
  customPath?: string | null,
): Promise<FfmpegPaths> {
  return invoke<FfmpegPaths>("studio_ensure_ffmpeg", {
    customPath: customPath?.trim() || null,
  });
}

export async function pickStudioFolder(title?: string): Promise<string | null> {
  return invoke<string | null>("studio_pick_folder", {
    title: title ?? null,
  });
}

export async function pickStudioFiles(options: {
  title?: string;
  extensions?: string[];
} = {}): Promise<string[]> {
  return invoke<string[]>("studio_pick_files", {
    title: options.title ?? null,
    extensions: options.extensions ?? null,
  });
}

export async function scanStudioSource(
  path: string,
  mode: ScanMode = "season",
): Promise<ScanResult> {
  return invoke<ScanResult>("studio_scan_source", { path, mode });
}

export async function probeStudioBatch(request: {
  custom_ffmpeg_path?: string | null;
  concurrency?: number;
  items: Array<{
    id: string;
    primary_video_path: string;
    external_audio_paths?: string[];
    alt_video_paths?: string[];
  }>;
}): Promise<ProbeBatchResult> {
  return invoke<ProbeBatchResult>("studio_probe_batch", { request });
}

export async function probeStudioSingle(
  path: string,
  customFfmpegPath?: string | null,
): Promise<ProbeResult> {
  return invoke<ProbeResult>("studio_probe_single", {
    customFfmpegPath: customFfmpegPath ?? null,
    path,
  });
}

export async function checkStudioExistingAssets(
  baseUrl: string,
  authToken: string,
  mediaId: string,
): Promise<ExistingCheckResponse> {
  return invoke<ExistingCheckResponse>("studio_check_existing", {
    baseUrl,
    authToken,
    mediaId,
  });
}

export async function startStudioJob(spec: StudioJobSpec): Promise<string> {
  return invoke<string>("studio_start_job", { spec });
}

export async function controlStudioJob(
  jobId: string,
  action: "pause" | "resume" | "cancel" | "skip_current",
  options: { authToken?: string; baseUrl?: string } = {},
): Promise<void> {
  await invoke("studio_control_job", {
    jobId,
    action,
    authToken: options.authToken ?? null,
    baseUrl: options.baseUrl ?? null,
  });
}

export async function listResumableStudioJobs(): Promise<ResumableJobInfo[]> {
  return invoke<ResumableJobInfo[]>("studio_list_resumable");
}

export async function listenFfmpegDownload(
  handler: (progress: FfmpegDownloadProgress) => void,
): Promise<() => void> {
  if (!isTauri()) return () => {};
  return listen<FfmpegDownloadProgress>(STUDIO_EVENTS.ffmpegDownload, (ev) => {
    handler(ev.payload);
  });
}

export async function listenJobProgress(
  handler: (ev: JobProgressEvent) => void,
): Promise<() => void> {
  if (!isTauri()) return () => {};
  return listen<JobProgressEvent>(STUDIO_EVENTS.jobProgress, (ev) => {
    handler(ev.payload);
  });
}

export async function listenEpisodeFinished(
  handler: (ev: EpisodeFinishedEvent) => void,
): Promise<() => void> {
  if (!isTauri()) return () => {};
  return listen<EpisodeFinishedEvent>(STUDIO_EVENTS.episodeFinished, (ev) => {
    handler(ev.payload);
  });
}

export async function listenStudioLogs(
  handler: (ev: StudioLogEvent) => void,
): Promise<() => void> {
  if (!isTauri()) return () => {};
  return listen<StudioLogEvent>(STUDIO_EVENTS.log, (ev) => {
    handler(ev.payload);
  });
}

export async function listenStudioDragDrop(handlers: {
  onHover: (active: boolean) => void;
  onDrop: (paths: string[]) => void;
}): Promise<() => void> {
  if (!isTauri()) return () => {};
  try {
    return await getCurrentWebview().onDragDropEvent((event) => {
      if (event.payload.type === "over") {
        handlers.onHover(true);
      } else if (event.payload.type === "leave") {
        handlers.onHover(false);
      } else if (event.payload.type === "drop") {
        handlers.onHover(false);
        if (event.payload.paths && event.payload.paths.length > 0) {
          handlers.onDrop(event.payload.paths);
        }
      }
    });
  } catch {
    return () => {};
  }
}
