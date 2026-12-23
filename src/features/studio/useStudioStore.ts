/**
 * State orchestrator for Admin Studio (`#/admin`).
 *
 * Coordinates ffmpeg environment checks, source scanning + ffprobe batch,
 * existing-asset lookup, episode edits, encoder preset configuration,
 * pipeline execution (`studio://*` events), pause/resume/cancel/skip, and resumable jobs.
 */

import { useCallback, useEffect, useMemo, useState } from "react";
import {
  API_BASE_URL,
} from "../../api/client";
import {
  listAdminMedia,
  type AdminMediaItem,
} from "../../api/admin";
import { searchMedia } from "../../api/endpoints";
import type { MediaSearchResult } from "../../api/types";
import { getSessionToken } from "../../api/session";
import {
  checkStudioEnvironment,
  checkStudioExistingAssets,
  controlStudioJob,
  ensureStudioFfmpeg,
  isStudioAvailable,
  listenEpisodeFinished,
  listenFfmpegDownload,
  listenJobProgress,
  listenStudioDragDrop,
  listenStudioLogs,
  listResumableStudioJobs,
  pickStudioFiles,
  pickStudioFolder,
  probeStudioBatch,
  scanStudioSource,
  startStudioJob,
} from "./studioApi";
import {
  autoSelectProfile,
  buildEditableEpisodes,
  buildStudioJobSpec,
  pickDefaultEncoder,
} from "./studioHelpers";
import type {
  EncoderPresetConfig,
  ExistingCheckResponse,
  FfmpegDownloadProgress,
  JobProgressEvent,
  ProbedEpisodeEditable,
  ResumableJobInfo,
  ScanMode,
  ScanResult,
  SkippedSampleFile,
  ScannedArtworkFile,
  StudioEnvironment,
  StudioLogEvent,
  StudioStep,
} from "./types";

const DEFAULT_CONFIG: EncoderPresetConfig = {
  video_encoder: "libx264",
  video_profile: "sdr",
  keep_10bit_hevc: false,
  cpu_preset: "medium",
  segment_duration_sec: 8,
  pack_byterange: true,
  audio_bitrate_kbps: 160,
  encode_concurrency: 1,
  upload_concurrency: 8,
  max_cached_episodes: 2,
  generate_scrub_atlas: true,
  scrub_interval_sec: 0,
  scrub_format: "jpg",
  generate_webvtt: true,
  publish: true,
  verify_before_commit: true,
  skip_existing_in_s3: true,
  upload_to_s3: true,
  keep_local_cache: false,
};

export type SelectedMediaCard = {
  id: string;
  title: string;
  year: number | null;
  kp_type: string;
  poster_url: string | null;
};

export function useStudioStore() {
  const [activeTab, setActiveTab] = useState<"upload" | "catalog">("upload");
  const [step, setStep] = useState<StudioStep>(1);

  // Environment / ffmpeg
  const [env, setEnv] = useState<StudioEnvironment | null>(null);
  const [envLoading, setEnvLoading] = useState(false);
  const [envError, setEnvError] = useState<string | null>(null);
  const [customFfmpegPath, setCustomFfmpegPath] = useState("");
  const [ffmpegDownloading, setFfmpegDownloading] =
    useState<FfmpegDownloadProgress | null>(null);

  // Resumable jobs
  const [resumableJobs, setResumableJobs] = useState<ResumableJobInfo[]>([]);

  // Step 1: Source & Media selection
  const [scanMode, setScanMode] = useState<ScanMode>("season");
  const [selectedPath, setSelectedPath] = useState("");
  const [dragActive, setDragActive] = useState(false);
  const [selectedMedia, setSelectedMedia] = useState<SelectedMediaCard | null>(null);
  const [manualMediaId, setManualMediaId] = useState("");
  const [mediaSearchQuery, setMediaSearchQuery] = useState("");
  const [mediaSearchResults, setMediaSearchResults] = useState<SelectedMediaCard[]>([]);
  const [mediaSearching, setMediaSearching] = useState(false);
  const [releaseName, setReleaseName] = useState("");
  const [releaseGroup, setReleaseGroup] = useState("");

  // Step 2: Scan + ffprobe
  const [probing, setProbing] = useState(false);
  const [probeStatus, setProbeStatus] = useState("");
  const [probeError, setProbeError] = useState<string | null>(null);
  const [scanResult, setScanResult] = useState<ScanResult | null>(null);

  // Step 3: Editable episodes
  const [episodes, setEpisodes] = useState<ProbedEpisodeEditable[]>([]);
  const [skippedSamples, setSkippedSamples] = useState<SkippedSampleFile[]>([]);
  const [artwork, setArtwork] = useState<ScannedArtworkFile[]>([]);
  const [existingCheckNote, setExistingCheckNote] = useState<string | null>(null);

  // Step 4: Config
  const [config, setConfig] = useState<EncoderPresetConfig>(DEFAULT_CONFIG);

  // Step 5 & 6: Active pipeline job
  const [activeJobId, setActiveJobId] = useState<string | null>(null);
  const [jobProgress, setJobProgress] = useState<JobProgressEvent | null>(null);
  const [logs, setLogs] = useState<StudioLogEvent[]>([]);
  const [startingJob, setStartingJob] = useState(false);
  const [jobError, setJobError] = useState<string | null>(null);

  const effectiveMediaId = useMemo(
    () => (selectedMedia?.id ?? manualMediaId).toString().trim(),
    [selectedMedia, manualMediaId],
  );

  const refreshEnvironment = useCallback(
    async (pathOverride?: string) => {
      if (!isStudioAvailable()) {
        setEnvError(
          "Админ-студия работает внутри настольного приложения Seans (Tauri 2).",
        );
        return;
      }
      setEnvLoading(true);
      setEnvError(null);
      try {
        const result = await checkStudioEnvironment(
          pathOverride ?? customFfmpegPath,
          true,
        );
        setEnv(result);
        if (result.available && result.encoders.length > 0) {
          setConfig((prev) => {
            const hasCurrent = result.encoders.some(
              (e) => e.name === prev.video_encoder && e.smoke_ok,
            );
            return hasCurrent
              ? prev
              : { ...prev, video_encoder: pickDefaultEncoder(result.encoders, prev.video_profile === "hevc") };
          });
        }
      } catch (err) {
        setEnvError(err instanceof Error ? err.message : String(err));
      } finally {
        setEnvLoading(false);
      }
    },
    [customFfmpegPath],
  );

  const refreshResumable = useCallback(async () => {
    if (!isStudioAvailable()) return;
    try {
      const list = await listResumableStudioJobs();
      setResumableJobs(list);
    } catch {
      // ignore when state dir doesn't exist yet
    }
  }, []);

  // Mount-time subscriptions & initial environment probe
  useEffect(() => {
    if (!isStudioAvailable()) {
      void refreshEnvironment();
      return;
    }
    void refreshEnvironment();
    void refreshResumable();

    let cancelled = false;
    const cleanups: Array<() => void> = [];

    void (async () => {
      try {
        const u1 = await listenFfmpegDownload((p) => {
          if (!cancelled) setFfmpegDownloading(p);
        });
        if (cancelled) u1();
        else cleanups.push(u1);

        const u2 = await listenStudioDragDrop({
          onHover: (active) => {
            if (!cancelled) setDragActive(active);
          },
          onDrop: (paths) => {
            if (cancelled || paths.length === 0) return;
            const first = paths[0];
            setSelectedPath(first);
            if (/\.(mkv|mp4|m4v|avi|mov|ts|m2ts|webm)$/i.test(first)) {
              setScanMode("single");
            } else {
              setScanMode((m) => (m === "single" ? "season" : m));
            }
          },
        });
        if (cancelled) u2();
        else cleanups.push(u2);

        const u3 = await listenJobProgress((ev) => {
          if (cancelled) return;
          setJobProgress(ev);
          setActiveJobId(ev.job_id);
          if (ev.status === "completed" || ev.status === "failed" || ev.status === "cancelled") {
            void refreshResumable();
          }
        });
        if (cancelled) u3();
        else cleanups.push(u3);

        const u4 = await listenEpisodeFinished(() => {
          // Snapshot already delivered on job-progress; trigger resumable refresh
          if (!cancelled) void refreshResumable();
        });
        if (cancelled) u4();
        else cleanups.push(u4);

        const u5 = await listenStudioLogs((entry) => {
          if (cancelled) return;
          setLogs((prev) => {
            const next = [...prev, entry];
            return next.length > 400 ? next.slice(next.length - 400) : next;
          });
        });
        if (cancelled) u5();
        else cleanups.push(u5);
      } catch {
        // Browser fallback
      }
    })();

    return () => {
      cancelled = true;
      for (const fn of cleanups) fn();
    };
  }, [refreshEnvironment, refreshResumable]);

  const downloadFfmpeg = useCallback(async () => {
    setEnvError(null);
    setFfmpegDownloading({ downloaded: 0, total: null });
    try {
      await ensureStudioFfmpeg(customFfmpegPath);
      setFfmpegDownloading(null);
      await refreshEnvironment();
    } catch (err) {
      setFfmpegDownloading(null);
      setEnvError(err instanceof Error ? err.message : String(err));
    }
  }, [customFfmpegPath, refreshEnvironment]);

  const browseFolder = useCallback(async () => {
    try {
      const picked = await pickStudioFolder("Выберите папку с видео");
      if (picked) {
        setSelectedPath(picked);
        if (scanMode === "single") setScanMode("season");
      }
    } catch (err) {
      setProbeError(err instanceof Error ? err.message : String(err));
    }
  }, [scanMode]);

  const browseFiles = useCallback(async () => {
    try {
      const picked = await pickStudioFiles({
        title: "Выберите видеофайл",
        extensions: ["mkv", "mp4", "m4v", "avi", "mov", "ts", "m2ts", "webm"],
      });
      if (picked.length > 0) {
        setSelectedPath(picked[0]);
        setScanMode("single");
      }
    } catch (err) {
      setProbeError(err instanceof Error ? err.message : String(err));
    }
  }, []);

  const browseCustomFfmpeg = useCallback(async () => {
    try {
      const picked = await pickStudioFiles({
        title: "Укажите путь к ffmpeg.exe",
        extensions: ["exe"],
      });
      if (picked.length > 0) {
        setCustomFfmpegPath(picked[0]);
        await refreshEnvironment(picked[0]);
      }
    } catch (err) {
      setEnvError(err instanceof Error ? err.message : String(err));
    }
  }, [refreshEnvironment]);

  const runMediaSearch = useCallback(async (q: string) => {
    setMediaSearchQuery(q);
    if (!q.trim()) {
      setMediaSearchResults([]);
      return;
    }
    setMediaSearching(true);
    try {
      const [foundSearch, foundAdmin] = await Promise.all([
        searchMedia(q.trim()).catch(() => [] as MediaSearchResult[]),
        listAdminMedia({ q: q.trim(), limit: 10 }).catch(() => [] as AdminMediaItem[]),
      ]);
      const merged = new Map<string, SelectedMediaCard>();
      for (const item of foundAdmin) {
        merged.set(item.id, {
          id: item.id,
          title: item.title,
          year: item.year,
          kp_type: item.kp_type,
          poster_url: item.poster_url,
        });
      }
      for (const item of foundSearch) {
        const idStr = String(item.id);
        if (!merged.has(idStr)) {
          merged.set(idStr, {
            id: idStr,
            title: item.title,
            year: item.year,
            kp_type: item.kp_type,
            poster_url: item.poster_url,
          });
        }
      }
      setMediaSearchResults(Array.from(merged.values()));
    } finally {
      setMediaSearching(false);
    }
  }, []);

  const runScanAndProbe = useCallback(async () => {
    const path = selectedPath.trim();
    if (!path) {
      setProbeError("Выберите файл или папку с медиа.");
      return;
    }
    setProbeError(null);
    setProbing(true);
    setStep(2);
    setProbeStatus("Сканирование файлов и парсинг имён…");

    try {
      const scanned = await scanStudioSource(path, scanMode);
      setScanResult(scanned);
      setSkippedSamples(scanned.skipped_samples);
      setArtwork(scanned.artwork);
      if (!releaseGroup && scanned.detected_release_group) {
        setReleaseGroup(scanned.detected_release_group);
      }
      if (!releaseName && scanned.detected_release_group) {
        setReleaseName(
          `${scanned.detected_release_group} ${scanned.episodes[0]?.quality || ""}`.trim(),
        );
      }
      if (scanned.episodes.length === 0) {
        setEpisodes([]);
        setProbeError(
          scanned.skipped_samples.length > 0
            ? `Все найденные файлы (${scanned.skipped_samples.length}) были отсеяны как сэмплы/трейлеры.`
            : "В выбранной папке не найдено видеофайлов.",
        );
        setStep(1);
        return;
      }

      setProbeStatus(
        `Запуск ffprobe (0 / ${scanned.episodes.length}) — проверка потоков, HDR, VFR и дорожек…`,
      );

      const probeItems = scanned.episodes.map((ep) => ({
        id: ep.id,
        primary_video_path: ep.primary_video_path,
        external_audio_paths: ep.external_audio.map((a) => a.path),
        alt_video_paths: ep.alt_video_candidates.map((a) => a.path),
      }));

      const probeBatch = await probeStudioBatch({
        custom_ffmpeg_path: customFfmpegPath.trim() || null,
        concurrency: 3,
        items: probeItems,
      });

      setProbeStatus("Проверка уже загруженных серий в каталоге S3…");
      let existingCheck: ExistingCheckResponse | null = null;
      const token = getSessionToken();
      if (effectiveMediaId && token) {
        try {
          existingCheck = await checkStudioExistingAssets(
            API_BASE_URL,
            token,
            effectiveMediaId,
          );
          setExistingCheckNote(
            existingCheck.assets.length > 0
              ? `В каталоге уже найдено ${existingCheck.assets.length} готовых серий.`
              : null,
          );
        } catch {
          setExistingCheckNote(null);
        }
      }

      const editable = buildEditableEpisodes(
        scanned,
        probeBatch,
        existingCheck,
        config.audio_bitrate_kbps,
      );
      setEpisodes(editable);

      const autoProfile = autoSelectProfile(editable);
      setConfig((prev) => {
        const isHevc = autoProfile === "hevc";
        return {
          ...prev,
          video_profile: autoProfile,
          video_encoder: env?.encoders?.length
            ? pickDefaultEncoder(env.encoders, isHevc)
            : prev.video_encoder,
        };
      });

      setStep(3);
    } catch (err) {
      setProbeError(err instanceof Error ? err.message : String(err));
      setStep(1);
    } finally {
      setProbing(false);
    }
  }, [
    selectedPath,
    scanMode,
    customFfmpegPath,
    releaseGroup,
    releaseName,
    effectiveMediaId,
    config.audio_bitrate_kbps,
    env,
  ]);

  const restoreSkippedSample = useCallback(
    (sample: SkippedSampleFile) => {
      setSkippedSamples((prev) => prev.filter((s) => s.path !== sample.path));
      const id = `restored_${sample.file_name}`;
      setEpisodes((prev) => [
        ...prev,
        {
          id,
          enabled: true,
          source_path: sample.path,
          relative_path: sample.relative_path,
          file_name: sample.file_name,
          size_bytes: sample.size_bytes,
          parsed_title: sample.file_name.replace(/\.[^.]+$/, ""),
          release_group: releaseGroup,
          quality: "",
          season: sample.season,
          episode: sample.episode,
          episode_end: null,
          is_pack: false,
          duration_sec: 0,
          width: 0,
          height: 0,
          fps: 24,
          is_vfr: false,
          cfr_rational: "24",
          pix_fmt: "",
          is_10bit: false,
          hdr_kind: "sdr",
          audio_tracks: [],
          subtitle_tracks: [],
          font_names: [],
          extract_mkv_fonts: false,
          alt_video_count: 0,
          in_s3_asset_id: null,
          in_s3_quality: null,
          probe_error: null,
          warnings: ["Восстановлено из отсеянных файлов"],
        },
      ]);
    },
    [releaseGroup],
  );

  const setAllEpisodesEnabled = useCallback((enabled: boolean) => {
    setEpisodes((prev) => prev.map((ep) => ({ ...ep, enabled })));
  }, []);

  const updateEpisode = useCallback(
    (id: string, updater: (ep: ProbedEpisodeEditable) => ProbedEpisodeEditable) => {
      setEpisodes((prev) => prev.map((ep) => (ep.id === id ? updater(ep) : ep)));
    },
    [],
  );

  const startCompilation = useCallback(async () => {
    const enabled = episodes.filter((e) => e.enabled);
    if (enabled.length === 0) {
      setJobError("Выберите хотя бы одну серию для компиляции.");
      return;
    }
    if (config.upload_to_s3 && !effectiveMediaId) {
      setJobError("Укажите Media ID карточки Seans для загрузки в S3.");
      return;
    }
    const token = getSessionToken() ?? "";
    if (config.upload_to_s3 && !token) {
      setJobError("Отсутствует JWT-токен администратора. Перезайдите в аккаунт.");
      return;
    }

    setJobError(null);
    setStartingJob(true);
    setLogs([]);
    setJobProgress(null);

    try {
      const spec = buildStudioJobSpec({
        mediaItemId: effectiveMediaId || "local-dry-run",
        mediaTitle: selectedMedia?.title || releaseName || "HLS Studio",
        baseUrl: API_BASE_URL,
        authToken: token,
        releaseName: releaseName || selectedPath.split(/[\\/]/).pop() || "HLS Release",
        releaseGroup,
        customFfmpegPath: customFfmpegPath.trim() || null,
        config,
        episodes,
      });
      const jobId = await startStudioJob(spec);
      setActiveJobId(jobId);
      setStep(5);
    } catch (err) {
      setJobError(err instanceof Error ? err.message : String(err));
    } finally {
      setStartingJob(false);
    }
  }, [
    episodes,
    config,
    effectiveMediaId,
    selectedMedia,
    releaseName,
    releaseGroup,
    selectedPath,
    customFfmpegPath,
  ]);

  const controlJob = useCallback(
    async (action: "pause" | "resume" | "cancel" | "skip_current") => {
      if (!activeJobId) return;
      try {
        await controlStudioJob(activeJobId, action, {
          authToken: getSessionToken() ?? undefined,
          baseUrl: API_BASE_URL,
        });
        if (action === "resume") {
          setJobError(null);
        }
      } catch (err) {
        setJobError(err instanceof Error ? err.message : String(err));
      }
    },
    [activeJobId],
  );

  const resumeSavedJob = useCallback(async (jobId: string) => {
    setJobError(null);
    const token = getSessionToken() ?? "";
    try {
      await controlStudioJob(jobId, "resume", {
        authToken: token,
        baseUrl: API_BASE_URL,
      });
      setActiveJobId(jobId);
      setLogs([]);
      setJobProgress(null);
      setStep(5);
    } catch (err) {
      setJobError(err instanceof Error ? err.message : String(err));
    }
  }, []);

  const resetWizard = useCallback(() => {
    setStep(1);
    setScanResult(null);
    setEpisodes([]);
    setSkippedSamples([]);
    setArtwork([]);
    setJobProgress(null);
    setLogs([]);
    setActiveJobId(null);
    setJobError(null);
    setProbeError(null);
  }, []);

  return {
    activeTab,
    setActiveTab,
    step,
    setStep,
    env,
    envLoading,
    envError,
    customFfmpegPath,
    setCustomFfmpegPath,
    ffmpegDownloading,
    downloadFfmpeg,
    refreshEnvironment,
    browseCustomFfmpeg,
    resumableJobs,
    resumeSavedJob,
    refreshResumable,
    scanMode,
    setScanMode,
    selectedPath,
    setSelectedPath,
    dragActive,
    browseFolder,
    browseFiles,
    selectedMedia,
    setSelectedMedia,
    manualMediaId,
    setManualMediaId,
    effectiveMediaId,
    mediaSearchQuery,
    mediaSearchResults,
    mediaSearching,
    runMediaSearch,
    releaseName,
    setReleaseName,
    releaseGroup,
    setReleaseGroup,
    probing,
    probeStatus,
    probeError,
    scanResult,
    runScanAndProbe,
    episodes,
    setEpisodes,
    skippedSamples,
    restoreSkippedSample,
    artwork,
    existingCheckNote,
    setAllEpisodesEnabled,
    updateEpisode,
    config,
    setConfig,
    activeJobId,
    jobProgress,
    logs,
    startingJob,
    jobError,
    startCompilation,
    controlJob,
    resetWizard,
  };
}

export type StudioStore = ReturnType<typeof useStudioStore>;
