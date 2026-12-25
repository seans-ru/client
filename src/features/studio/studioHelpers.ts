/**
 * Pure, unit-testable helpers for Admin Studio (episode mapping, preset detection,
 * duplicate detection, S3/SSD estimation, formatting).
 */

import type {
  EditableAudioTrack,
  EditableSubtitleTrack,
  EncoderCapability,
  EncoderPresetConfig,
  ExistingCheckResponse,
  PipelineEpisodeSpec,
  ProbeBatchResult,
  ProbedEpisodeEditable,
  ScanResult,
  StudioJobSpec,
  VideoProfile,
} from "./types";

function makeSlug(raw: string, fallback: string): string {
  const clean = raw
    .toLowerCase()
    .replace(/[^a-z0-9_-]+/g, "_")
    .replace(/^_+|_+$/g, "")
    .slice(0, 44);
  return clean.length >= 2 ? clean : fallback;
}

function allocateUniqueSlug(base: string, used: Set<string>): string {
  if (!used.has(base)) {
    used.add(base);
    return base;
  }
  for (let i = 2; i < 200; i += 1) {
    const candidate = `${base.slice(0, 44)}_${i}`;
    if (!used.has(candidate)) {
      used.add(candidate);
      return candidate;
    }
  }
  const fallback = `${base}_${used.size + 1}`;
  used.add(fallback);
  return fallback;
}

function inferLangFromCode(raw: string): string {
  const l = raw.trim().toLowerCase();
  if (["ru", "rus", "russian"].includes(l)) return "ru";
  if (["ja", "jpn", "jp", "japanese"].includes(l)) return "ja";
  if (["en", "eng", "english"].includes(l)) return "en";
  if (["uk", "ukr", "ukrainian"].includes(l)) return "uk";
  if (["de", "deu", "ger"].includes(l)) return "de";
  if (["fr", "fra", "fre"].includes(l)) return "fr";
  if (["ko", "kor"].includes(l)) return "ko";
  if (["zh", "zho", "chi"].includes(l)) return "zh";
  return l || "und";
}

function classifyAudioMetadata(
  langRaw: string,
  title: string,
  fallbackKind = "",
  fallbackLabel = "",
  fallbackFlags: string[] = [],
): { language: string; slugBase: string; label: string; flags: string[] } {
  const language = inferLangFromCode(langRaw);
  const lower = `${title} ${fallbackLabel} ${fallbackFlags.join(" ")}`.toLowerCase();
  let kind = fallbackKind;
  let flags = [...fallbackFlags];

  if (!kind) {
    if (lower.includes("anilibria") || lower.includes("anidub") || lower.includes("shiza") || lower.includes("дубляж") || lower.includes("dub")) {
      kind = "dub";
      flags = Array.from(new Set([...flags, "dub", "studio_dub"]));
    } else if (lower.includes("одноголос") || lower.includes("onevoice") || lower.includes("avo")) {
      kind = "onevoice";
      flags = Array.from(new Set([...flags, "one_voice"]));
    } else if (lower.includes("многоголос") || lower.includes("studio band") || lower.includes("dream cast") || lower.includes("voice")) {
      kind = "vo";
      flags = Array.from(new Set([...flags, "voice"]));
    } else if (language === "ja" || lower.includes("orig") || lower.includes("ориг")) {
      kind = "orig";
      flags = Array.from(new Set([...flags, "original"]));
    } else {
      kind = "audio";
    }
  }

  const label =
    title.trim() ||
    fallbackLabel.trim() ||
    (kind === "dub"
      ? "Дубляж"
      : kind === "vo"
        ? "Многоголосый"
        : kind === "onevoice"
          ? "Одноголосый"
          : kind === "orig"
            ? `Оригинал (${language.toUpperCase()})`
            : `Аудио (${language.toUpperCase()})`);

  return {
    language,
    slugBase: makeSlug(`${language}_${kind}`, `${language}_audio`),
    label,
    flags,
  };
}

function classifySubMetadata(
  langRaw: string,
  title: string,
  forced: boolean,
  fallbackKind = "",
  fallbackLabel = "",
): { language: string; slugBase: string; label: string } {
  const language = inferLangFromCode(langRaw);
  const lower = `${title} ${fallbackLabel}`.toLowerCase();
  const kind =
    forced || fallbackKind === "forced" || lower.includes("forced") || lower.includes("форс")
      ? "forced"
      : fallbackKind === "signs" || lower.includes("sign") || lower.includes("надпис")
        ? "signs"
        : "full";
  const label =
    title.trim() ||
    fallbackLabel.trim() ||
    (kind === "signs"
      ? "Надписи"
      : kind === "forced"
        ? "Форсированные"
        : `Субтитры (${language.toUpperCase()})`);
  return {
    language,
    slugBase: makeSlug(`${language}_${kind}`, `${language}_full`),
    label,
  };
}

/** Merge scan draft + ffprobe output + S3 existing asset lookup into editable rows for Step 3. */
export function buildEditableEpisodes(
  scan: ScanResult,
  probeBatch: ProbeBatchResult | null,
  existing: ExistingCheckResponse | null,
  defaultAudioBitrate = 160,
): ProbedEpisodeEditable[] {
  const probeById = new Map(
    (probeBatch?.results ?? []).map((r) => [r.id, r] as const),
  );
  const existingByKey = new Map<string, { asset_id: string; quality: string }>();
  for (const a of existing?.assets ?? []) {
    if (a.status === "ready") {
      existingByKey.set(`${a.season}:${a.episode}`, {
        asset_id: a.asset_id,
        quality: a.quality,
      });
    }
  }

  const rows: ProbedEpisodeEditable[] = scan.episodes.map((draft) => {
    const probed = probeById.get(draft.id);
    const probe = probed?.probe ?? null;
    const v0 = probe?.video_streams[0] ?? null;
    const existingHit = existingByKey.get(`${draft.season}:${draft.episode}`) ?? null;
    const warnings: string[] = [];

    if (probed?.error) {
      warnings.push(`Ошибка ffprobe: ${probed.error}`);
    }
    if (v0?.hdr_kind === "hdr10") {
      warnings.push("HDR10 (PQ) — требуется тонмаппинг");
    } else if (v0?.hdr_kind === "hlg") {
      warnings.push("HLG HDR — требуется тонмаппинг");
    }
    if (v0?.is_10bit) {
      warnings.push("10-bit исходник — рекомендуется Anime 10-bit");
    }
    if (v0?.is_vfr) {
      warnings.push(`VFR (${v0.fps.toFixed(2)} fps → CFR ${v0.suggested_cfr})`);
    }
    if (draft.is_pack || (draft.episode_end && draft.episode_end > draft.episode)) {
      warnings.push(`Многосерийный пак E${draft.episode}–E${draft.episode_end}`);
    }
    if (probe && probe.duration_sec > 0 && probe.duration_sec < 180 && scan.episodes.length >= 3) {
      warnings.push(`Короткая длительность (${Math.round(probe.duration_sec)} с)`);
    }
    if (existingHit) {
      warnings.push(`Уже в S3 (${existingHit.quality || "ready"})`);
    }

    const usedAudioSlugs = new Set<string>();
    const audioTracks: EditableAudioTrack[] = [];
    const primaryAudioStreams = probe?.audio_streams ?? [];
    const defaultEmbeddedIdx = Math.max(
      0,
      primaryAudioStreams.findIndex((a) => a.is_default),
    );

    for (const a of primaryAudioStreams) {
      const meta = classifyAudioMetadata(a.language, a.title, "", "", []);
      const slug = allocateUniqueSlug(meta.slugBase, usedAudioSlugs);
      audioTracks.push({
        id: `${draft.id}_emb_a_${a.index}`,
        enabled: true,
        slug,
        language: meta.language,
        label: meta.label,
        flags: meta.flags,
        source_kind: "embedded",
        source_path: draft.primary_video_path,
        stream_index: a.type_index ?? audioTracks.length,
        codec_name: a.codec_name,
        channels: a.channels,
        bitrate_kbps: defaultAudioBitrate,
        offset_ms: 0,
        is_default: audioTracks.length === defaultEmbeddedIdx,
      });
    }

    // External sidecar audio files
    for (let i = 0; i < draft.external_audio.length; i += 1) {
      const ext = draft.external_audio[i];
      const extProbe = probed?.external_audio_probes[i];
      const firstStream = extProbe?.audio_streams[0];
      const meta = classifyAudioMetadata(
        ext.hints.language,
        firstStream?.title ?? "",
        ext.hints.kind,
        ext.hints.label,
        ext.hints.flags,
      );
      const slug = allocateUniqueSlug(meta.slugBase, usedAudioSlugs);
      audioTracks.push({
        id: `${draft.id}_ext_a_${i}`,
        enabled: true,
        slug,
        language: meta.language,
        label: meta.label,
        flags: meta.flags,
        source_kind: "external",
        source_path: ext.path,
        stream_index: firstStream?.type_index ?? 0,
        codec_name: firstStream?.codec_name ?? ext.extension,
        channels: firstStream?.channels ?? 2,
        bitrate_kbps: defaultAudioBitrate,
        offset_ms: 0,
        is_default: false,
      });
    }

    // Compatible alternate `.mkv` files (within ±2% duration) offered as additional audio tracks
    const compatibleAlts = (probed?.alt_video_probes ?? []).filter((a) => a.compatible);
    for (let altIdx = 0; altIdx < compatibleAlts.length; altIdx += 1) {
      const alt = compatibleAlts[altIdx];
      for (const a of alt.probe.audio_streams) {
        const meta = classifyAudioMetadata(
          a.language,
          a.title || alt.file_name.replace(/\.[^.]+$/, ""),
          "dub",
          alt.file_name.replace(/\.[^.]+$/, ""),
          ["dub"],
        );
        const slug = allocateUniqueSlug(meta.slugBase, usedAudioSlugs);
        audioTracks.push({
          id: `${draft.id}_alt_a_${altIdx}_${a.index}`,
          enabled: true,
          slug,
          language: meta.language,
          label: meta.label,
          flags: meta.flags,
          source_kind: "alternate_video",
          source_path: alt.path,
          stream_index: a.index,
          codec_name: a.codec_name,
          channels: a.channels,
          bitrate_kbps: defaultAudioBitrate,
          offset_ms: 0,
          is_default: false,
        });
      }
    }

    // Ensure strictly one enabled audio track is default
    if (audioTracks.length > 0 && !audioTracks.some((a) => a.is_default)) {
      audioTracks[0].is_default = true;
    }

    const usedSubSlugs = new Set<string>();
    const subtitleTracks: EditableSubtitleTrack[] = [];
    const embeddedSubs = probe?.subtitle_streams ?? [];

    for (const s of embeddedSubs) {
      const meta = classifySubMetadata(s.language, s.title, s.is_forced);
      const slug = allocateUniqueSlug(meta.slugBase, usedSubSlugs);
      subtitleTracks.push({
        id: `${draft.id}_emb_s_${s.index}`,
        enabled: !s.is_bitmap,
        slug,
        language: meta.language,
        label: meta.label,
        flags: s.is_forced ? ["forced"] : [],
        source_kind: "embedded",
        source_path: draft.primary_video_path,
        stream_index: s.type_index ?? subtitleTracks.length,
        codec_name: s.codec_name,
        is_default: s.is_default,
        is_forced: s.is_forced,
        is_bitmap: s.is_bitmap,
        generate_hls_vtt: false,
      });
    }

    for (let i = 0; i < draft.external_subtitles.length; i += 1) {
      const ext = draft.external_subtitles[i];
      const forced = ext.hints.kind === "forced";
      const meta = classifySubMetadata(
        ext.hints.language,
        ext.hints.label || ext.file_name.replace(/\.[^.]+$/, ""),
        forced,
        ext.hints.kind,
        ext.hints.label,
      );
      const slug = allocateUniqueSlug(meta.slugBase, usedSubSlugs);
      subtitleTracks.push({
        id: `${draft.id}_ext_s_${i}`,
        enabled: true,
        slug,
        language: meta.language,
        label: meta.label,
        flags: ext.hints.flags,
        source_kind: "external",
        source_path: ext.path,
        stream_index: 0,
        codec_name: ext.extension,
        is_default: false,
        is_forced: forced,
        is_bitmap: false,
        generate_hls_vtt: false,
      });
    }

    const mkvFonts = (probe?.attachments ?? [])
      .filter((a) => /\.(ttf|otf|ttc)$/i.test(a.filename))
      .map((a) => a.filename);
    const extFonts = draft.external_fonts.map((f) => f.file_name);
    const fontNames = Array.from(new Set([...mkvFonts, ...extFonts]));

    return {
      id: draft.id,
      enabled: !probed?.error,
      source_path: draft.primary_video_path,
      relative_path: draft.relative_path,
      file_name: draft.file_name,
      size_bytes: draft.size_bytes,
      parsed_title: draft.parsed_title,
      release_group: draft.release_group || scan.detected_release_group,
      quality: draft.quality || (v0 ? `${v0.height}p` : ""),
      season: draft.season,
      episode: draft.episode,
      episode_end: draft.episode_end,
      is_pack: draft.is_pack,
      duration_sec: probe?.duration_sec ?? 0,
      width: v0?.width ?? 0,
      height: v0?.height ?? 0,
      fps: v0?.fps ?? 24,
      is_vfr: v0?.is_vfr ?? false,
      cfr_rational: v0?.suggested_cfr ?? "24",
      pix_fmt: v0?.pix_fmt ?? "",
      is_10bit: v0?.is_10bit ?? false,
      hdr_kind: v0?.hdr_kind ?? "sdr",
      audio_tracks: audioTracks,
      subtitle_tracks: subtitleTracks,
      font_names: fontNames,
      extract_mkv_fonts: fontNames.length > 0,
      alt_video_count: draft.alt_video_candidates.length,
      in_s3_asset_id: existingHit?.asset_id ?? null,
      in_s3_quality: existingHit?.quality ?? null,
      probe_error: probed?.error ?? null,
      warnings,
    };
  });

  // Detect duplicate (season, episode) pairs among enabled episodes
  return markDuplicateWarnings(rows);
}

export function detectDuplicateEpisodeIds(
  episodes: Pick<ProbedEpisodeEditable, "id" | "enabled" | "season" | "episode">[],
): Set<string> {
  const counts = new Map<string, number>();
  for (const ep of episodes) {
    if (!ep.enabled || (ep.season === 0 && ep.episode === 0)) continue;
    const key = `${ep.season}:${ep.episode}`;
    counts.set(key, (counts.get(key) ?? 0) + 1);
  }
  const dupes = new Set<string>();
  for (const ep of episodes) {
    if (!ep.enabled || (ep.season === 0 && ep.episode === 0)) continue;
    if ((counts.get(`${ep.season}:${ep.episode}`) ?? 0) > 1) {
      dupes.add(ep.id);
    }
  }
  return dupes;
}

function markDuplicateWarnings(rows: ProbedEpisodeEditable[]): ProbedEpisodeEditable[] {
  const dupes = detectDuplicateEpisodeIds(rows);
  if (dupes.size === 0) return rows;
  return rows.map((r) =>
    dupes.has(r.id)
      ? { ...r, warnings: Array.from(new Set([...r.warnings, "Дубликат номера серии"])) }
      : r,
  );
}

/** Auto-recommend encoder profile based on probed video metadata across enabled episodes. */
export function autoSelectProfile(
  episodes: Pick<ProbedEpisodeEditable, "enabled" | "hdr_kind" | "is_10bit">[],
): VideoProfile {
  const active = episodes.filter((e) => e.enabled);
  if (active.length === 0) return "sdr";
  const hdrCount = active.filter((e) => e.hdr_kind === "hdr10" || e.hdr_kind === "hlg").length;
  if (hdrCount >= Math.ceil(active.length / 2)) {
    return "hdr_to_sdr";
  }
  const tenBitCount = active.filter((e) => e.is_10bit).length;
  if (tenBitCount >= Math.ceil(active.length / 2)) {
    return "anime_10bit";
  }
  return "sdr";
}

/** Pick best working video encoder from detected capabilities (GPU preferred for H.264). */
export function pickDefaultEncoder(
  capabilities: EncoderCapability[],
  preferHevc = false,
): string {
  const ok = capabilities.filter((c) => c.smoke_ok);
  if (preferHevc) {
    const gpuHevc = ok.find((c) => c.is_hevc && c.is_gpu);
    if (gpuHevc) return gpuHevc.name;
    const cpuHevc = ok.find((c) => c.is_hevc);
    if (cpuHevc) return cpuHevc.name;
  }
  const gpuH264 = ok.find((c) => !c.is_hevc && c.is_gpu);
  if (gpuH264) return gpuH264.name;
  const cpuH264 = ok.find((c) => !c.is_hevc);
  if (cpuH264) return cpuH264.name;
  return "libx264";
}

/** Estimate S3 output size and peak local SSD cache size (bounded by `max_cached_episodes <= 2`). */
export function estimateStorage(
  episodes: Pick<ProbedEpisodeEditable, "enabled" | "duration_sec" | "height">[],
  config: Pick<
    EncoderPresetConfig,
    "video_profile" | "audio_bitrate_kbps" | "max_cached_episodes" | "generate_scrub_atlas"
  >,
): { totalS3Bytes: number; peakSsdCacheBytes: number } {
  const active = episodes.filter((e) => e.enabled);
  let totalS3Bytes = 0;
  let maxSingleEpBytes = 0;

  const profileVideoBps: Record<VideoProfile, number> = {
    sdr: 9_400_000, // 240p..1080p ladder sum
    hdr_to_sdr: 9_600_000,
    anime_10bit: 11_500_000, // +25% bitrate on anime gradients
    hevc: 5_800_000, // HEVC ~40% smaller
    fast_preview: 4_000_000, // 480p + 720p + 1080p
    single_1080p: 5_200_000, // 1080p only
  };

  for (const ep of active) {
    const dur = ep.duration_sec > 0 ? ep.duration_sec : 1440;
    const videoBps =
      config.video_profile === "single_1080p" && ep.height > 0 && ep.height < 1080
        ? ep.height <= 480
          ? 1_300_000
          : 3_000_000
        : profileVideoBps[config.video_profile];
    const audioBps = config.audio_bitrate_kbps * 1000 * 2; // ~2 tracks typical
    const spriteOverhead = config.generate_scrub_atlas ? 4 * 1024 * 1024 : 0;
    const epBytes = Math.round(((videoBps + audioBps) * dur) / 8) + spriteOverhead;
    totalS3Bytes += epBytes;
    if (epBytes > maxSingleEpBytes) maxSingleEpBytes = epBytes;
  }

  const cachedEps = Math.max(1, Math.min(2, config.max_cached_episodes || 2));
  return {
    totalS3Bytes,
    peakSsdCacheBytes: maxSingleEpBytes * cachedEps,
  };
}

export function formatDuration(sec: number): string {
  if (!Number.isFinite(sec) || sec <= 0) return "—";
  const total = Math.round(sec);
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  if (h > 0) return `${h}:${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
  return `${m}:${String(s).padStart(2, "0")}`;
}

export function formatBitrateKbps(kbps: number): string {
  if (!Number.isFinite(kbps) || kbps <= 0) return "—";
  if (kbps >= 1000) return `${(kbps / 1000).toFixed(2)} Мбит/с`;
  return `${Math.round(kbps)} кбит/с`;
}

export function formatEta(sec: number | null | undefined): string {
  if (sec == null || !Number.isFinite(sec) || sec <= 0) return "—";
  const total = Math.round(sec);
  if (total < 60) return `${total} с`;
  const m = Math.floor(total / 60);
  const s = total % 60;
  if (m < 60) return `${m} мин ${s} с`;
  const h = Math.floor(m / 60);
  const rm = m % 60;
  return `${h} ч ${rm} мин`;
}

export function formatBytesSpeed(bps: number): string {
  if (!Number.isFinite(bps) || bps <= 0) return "—";
  const mb = bps / (1024 * 1024);
  if (mb >= 1) return `${mb.toFixed(1)} МБ/с`;
  return `${Math.round(bps / 1024)} КБ/с`;
}

export function buildStudioJobSpec(params: {
  mediaItemId: string;
  mediaTitle: string;
  baseUrl: string;
  authToken: string;
  releaseName: string;
  releaseGroup: string;
  customFfmpegPath: string | null;
  config: EncoderPresetConfig;
  episodes: ProbedEpisodeEditable[];
}): StudioJobSpec {
  const pipelineEpisodes: PipelineEpisodeSpec[] = params.episodes
    .filter((ep) => ep.enabled)
    .map((ep) => ({
      id: ep.id,
      source_path: ep.source_path,
      file_name: ep.file_name,
      size_bytes: ep.size_bytes,
      season: ep.season,
      episode: ep.episode,
      episode_end: ep.episode_end,
      title: ep.parsed_title,
      release_name: ep.file_name,
      release_group: ep.release_group || params.releaseGroup,
      quality: ep.quality,
      cfr_rational: ep.cfr_rational || "24",
      audio_tracks: ep.audio_tracks.map((a) => ({
        enabled: a.enabled,
        slug: a.slug,
        language: a.language,
        label: a.label,
        flags: a.flags,
        source_kind: a.source_kind,
        source_path: a.source_path,
        stream_index: a.stream_index,
        bitrate_kbps: a.bitrate_kbps || params.config.audio_bitrate_kbps,
        offset_ms: a.offset_ms,
        is_default: a.is_default,
      })),
      subtitle_tracks: ep.subtitle_tracks.map((s) => ({
        enabled: s.enabled,
        slug: s.slug,
        language: s.language,
        label: s.label,
        flags: s.flags,
        source_kind: s.source_kind,
        source_path: s.source_path,
        stream_index: s.stream_index,
        codec_name: s.codec_name,
        is_default: s.is_default,
        is_forced: s.is_forced,
        generate_hls_vtt: s.generate_hls_vtt,
      })),
      extract_mkv_fonts: ep.extract_mkv_fonts,
      external_fonts: [],
    }));

  return {
    job_id: "",
    media_item_id: params.mediaItemId.trim(),
    media_title: params.mediaTitle.trim(),
    base_url: params.baseUrl,
    auth_token: params.authToken,
    release_name: params.releaseName.trim() || params.mediaTitle.trim() || "HLS Release",
    release_group: params.releaseGroup.trim(),
    publish: params.config.publish,
    verify_before_commit: params.config.verify_before_commit,
    skip_existing_in_s3: params.config.skip_existing_in_s3,
    replace_asset_id: null,
    custom_ffmpeg_path: params.customFfmpegPath,
    cache_dir: null,
    keep_local_cache: params.config.keep_local_cache,
    upload_to_s3: params.config.upload_to_s3,
    video_encoder: params.config.video_encoder,
    video_profile: params.config.video_profile,
    keep_10bit_hevc: params.config.keep_10bit_hevc,
    cpu_preset: params.config.cpu_preset,
    segment_duration_sec: params.config.segment_duration_sec,
    pack_byterange: params.config.pack_byterange,
    audio_bitrate_kbps: params.config.audio_bitrate_kbps,
    encode_concurrency: params.config.encode_concurrency,
    upload_concurrency: params.config.upload_concurrency,
    max_cached_episodes: params.config.max_cached_episodes,
    generate_scrub_atlas: params.config.generate_scrub_atlas,
    scrub_interval_sec: params.config.scrub_interval_sec > 0 ? params.config.scrub_interval_sec : null,
    scrub_format: params.config.scrub_format,
    episodes: pipelineEpisodes,
  };
}
