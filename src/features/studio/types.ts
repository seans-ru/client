/**
 * TypeScript DTOs mirroring `src-tauri/src/studio/` Rust serde structs 1-to-1.
 */

export type ScanMode = "single" | "season" | "series";

export type VideoProfile =
  | "sdr"
  | "hdr_to_sdr"
  | "anime_10bit"
  | "hevc"
  | "fast_preview"
  | "single_1080p";

export type HdrKind = "sdr" | "hdr10" | "hlg";

export type TrackPathHints = {
  language: string;
  kind: string;
  label: string;
  flags: string[];
  confidence: number;
};

export type ExternalSidecarFile = {
  path: string;
  file_name: string;
  size_bytes: number;
  extension: string;
  hints: TrackPathHints;
};

export type ScannedEpisodeDraft = {
  id: string;
  primary_video_path: string;
  relative_path: string;
  file_name: string;
  size_bytes: number;
  src_fingerprint: string;
  parsed_title: string;
  release_group: string;
  quality: string;
  season: number;
  episode: number;
  episode_end: number | null;
  is_pack: boolean;
  version: number;
  folder_hints: TrackPathHints;
  external_audio: ExternalSidecarFile[];
  external_subtitles: ExternalSidecarFile[];
  external_fonts: ExternalSidecarFile[];
  alt_video_candidates: ExternalSidecarFile[];
};

export type SkippedSampleFile = {
  path: string;
  relative_path: string;
  file_name: string;
  size_bytes: number;
  reason: string;
  season: number;
  episode: number;
};

export type ScannedArtworkFile = {
  path: string;
  file_name: string;
  kind: string;
  size_bytes: number;
};

export type ScanResult = {
  root_path: string;
  mode: string;
  episodes: ScannedEpisodeDraft[];
  skipped_samples: SkippedSampleFile[];
  artwork: ScannedArtworkFile[];
  detected_release_group: string;
};

export type ProbeVideoStream = {
  index: number;
  codec_name: string;
  profile: string | null;
  level: number | null;
  width: number;
  height: number;
  r_frame_rate: string;
  avg_frame_rate: string;
  fps: number;
  is_vfr: boolean;
  suggested_cfr: string;
  sample_aspect_ratio: string;
  sar_num: number;
  sar_den: number;
  dar: number;
  pix_fmt: string;
  is_10bit: boolean;
  color_space: string | null;
  color_transfer: string | null;
  color_primaries: string | null;
  color_range: string | null;
  hdr_kind: HdrKind;
  bitrate: number | null;
};

export type ProbeAudioStream = {
  index: number;
  type_index?: number;
  codec_name: string;
  channels: number;
  channel_layout: string | null;
  sample_rate: number;
  language: string;
  title: string;
  bitrate: number | null;
  is_default: boolean;
};

export type ProbeSubtitleStream = {
  index: number;
  type_index?: number;
  codec_name: string;
  language: string;
  title: string;
  is_default: boolean;
  is_forced: boolean;
  is_bitmap: boolean;
};

export type ProbeAttachmentStream = {
  index: number;
  filename: string;
  mimetype: string;
  size_bytes: number | null;
};

export type ProbeChapter = {
  start_sec: number;
  end_sec: number;
  title: string;
};

export type ProbeResult = {
  path: string;
  duration_sec: number;
  size_bytes: number;
  container_name: string;
  bitrate: number | null;
  video_streams: ProbeVideoStream[];
  audio_streams: ProbeAudioStream[];
  subtitle_streams: ProbeSubtitleStream[];
  attachments: ProbeAttachmentStream[];
  chapters: ProbeChapter[];
};

export type AltVideoAudioCandidate = {
  path: string;
  file_name: string;
  duration_sec: number;
  duration_diff_pct: number;
  compatible: boolean;
  probe: ProbeResult;
};

export type ProbeBatchEpisodeOutput = {
  id: string;
  probe: ProbeResult | null;
  external_audio_probes: ProbeResult[];
  alt_video_probes: AltVideoAudioCandidate[];
  error: string | null;
};

export type ProbeBatchResult = {
  results: ProbeBatchEpisodeOutput[];
};

export type EncoderCapability = {
  name: string;
  label: string;
  is_gpu: boolean;
  is_hevc: boolean;
  compiled_in: boolean;
  smoke_ok: boolean;
  detail: string | null;
};

export type StudioEnvironment = {
  available: boolean;
  ffmpeg_path: string | null;
  ffprobe_path: string | null;
  version: string | null;
  source: string | null;
  has_zscale: boolean;
  has_tonemap: boolean;
  has_deband: boolean;
  has_libplacebo: boolean;
  has_libwebp: boolean;
  encoders: EncoderCapability[];
  cache_dir: string;
  state_dir: string;
};

export type FfmpegDownloadProgress = {
  downloaded: number;
  total: number | null;
};

export type FfmpegPaths = {
  available: boolean;
  ffmpeg_path: string;
  ffprobe_path: string;
  version: string;
  source: string;
};

export type ExistingAssetCheckItem = {
  episode_id: string;
  asset_id: string;
  season: number;
  episode: number;
  quality: string;
  status: string;
  source: string;
  total_size_bytes: number;
};

export type ExistingCheckResponse = {
  media_id: string;
  assets: ExistingAssetCheckItem[];
};

export type EditableAudioTrack = {
  id: string;
  enabled: boolean;
  slug: string;
  language: string;
  label: string;
  flags: string[];
  source_kind: "embedded" | "external" | "alternate_video";
  source_path: string;
  stream_index: number;
  codec_name: string;
  channels: number;
  bitrate_kbps: number;
  offset_ms: number;
  is_default: boolean;
};

export type EditableSubtitleTrack = {
  id: string;
  enabled: boolean;
  slug: string;
  language: string;
  label: string;
  flags: string[];
  source_kind: "embedded" | "external";
  source_path: string;
  stream_index: number;
  codec_name: string;
  is_default: boolean;
  is_forced: boolean;
  is_bitmap: boolean;
  generate_hls_vtt: boolean;
};

export type ProbedEpisodeEditable = {
  id: string;
  enabled: boolean;
  source_path: string;
  relative_path: string;
  file_name: string;
  size_bytes: number;
  parsed_title: string;
  release_group: string;
  quality: string;
  season: number;
  episode: number;
  episode_end: number | null;
  is_pack: boolean;
  duration_sec: number;
  width: number;
  height: number;
  fps: number;
  is_vfr: boolean;
  cfr_rational: string;
  pix_fmt: string;
  is_10bit: boolean;
  hdr_kind: HdrKind;
  audio_tracks: EditableAudioTrack[];
  subtitle_tracks: EditableSubtitleTrack[];
  font_names: string[];
  extract_mkv_fonts: boolean;
  alt_video_count: number;
  in_s3_asset_id: string | null;
  in_s3_quality: string | null;
  probe_error: string | null;
  warnings: string[];
};

export type EncoderPresetConfig = {
  video_encoder: string;
  video_profile: VideoProfile;
  keep_10bit_hevc: boolean;
  cpu_preset: string;
  segment_duration_sec: number;
  pack_byterange: boolean;
  audio_bitrate_kbps: number;
  encode_concurrency: number;
  upload_concurrency: number;
  max_cached_episodes: number;
  generate_scrub_atlas: boolean;
  scrub_interval_sec: number;
  scrub_format: "jpg" | "webp";
  generate_webvtt: boolean;
  publish: boolean;
  verify_before_commit: boolean;
  skip_existing_in_s3: boolean;
  upload_to_s3: boolean;
  keep_local_cache: boolean;
};

export type PipelineEpisodeSpec = {
  id: string;
  source_path: string;
  file_name: string;
  size_bytes: number;
  season: number;
  episode: number;
  episode_end: number | null;
  title: string;
  release_name: string;
  release_group: string;
  quality: string;
  cfr_rational: string;
  audio_tracks: Array<{
    enabled: boolean;
    slug: string;
    language: string;
    label: string;
    flags: string[];
    source_kind: string;
    source_path: string;
    stream_index: number;
    bitrate_kbps: number;
    offset_ms: number;
    is_default: boolean;
  }>;
  subtitle_tracks: Array<{
    enabled: boolean;
    slug: string;
    language: string;
    label: string;
    flags: string[];
    source_kind: string;
    source_path: string;
    stream_index: number;
    codec_name: string;
    is_default: boolean;
    is_forced: boolean;
    generate_hls_vtt: boolean;
  }>;
  extract_mkv_fonts: boolean;
  external_fonts?: string[];
};

export type StudioJobSpec = {
  job_id: string;
  media_item_id: string;
  media_title: string;
  base_url: string;
  auth_token: string;
  release_name: string;
  release_group: string;
  publish: boolean;
  verify_before_commit: boolean;
  skip_existing_in_s3: boolean;
  replace_asset_id: string | null;
  custom_ffmpeg_path: string | null;
  cache_dir: string | null;
  keep_local_cache: boolean;
  upload_to_s3: boolean;
  video_encoder: string;
  video_profile: VideoProfile;
  keep_10bit_hevc: boolean;
  cpu_preset: string;
  segment_duration_sec: number;
  pack_byterange: boolean;
  audio_bitrate_kbps: number;
  encode_concurrency: number;
  upload_concurrency: number;
  max_cached_episodes: number;
  generate_scrub_atlas: boolean;
  scrub_interval_sec: number | null;
  scrub_format: string;
  episodes: PipelineEpisodeSpec[];
};

export type EpisodePipelineStatus =
  | "pending"
  | "encoding"
  | "encoded"
  | "uploading"
  | "uploaded"
  | "committed"
  | "skipped"
  | "failed";

export type JobRunStatus =
  | "running"
  | "paused"
  | "completed"
  | "cancelled"
  | "failed";

export type EpisodeCheckpoint = {
  ep_idx: number;
  episode_id_local: string;
  season: number;
  episode: number;
  file_name: string;
  status: EpisodePipelineStatus;
  backend_episode_id: string | null;
  asset_id: string | null;
  s3_prefix: string | null;
  work_dir: string | null;
  completed_video_rungs: string[];
  completed_audio_slugs: string[];
  completed_sub_slugs: string[];
  scrub_done: boolean;
  encoded_done: boolean;
  uploaded_files: string[];
  total_files: number;
  total_bytes: number;
  master_key: string | null;
  error: string | null;
};

export type ActiveEpisodeProgress = {
  ep_idx: number;
  file_name: string;
  season: number;
  episode: number;
  stage: string;
  rung: string | null;
  pct: number;
  fps: number;
  speed: number;
  bitrate_kbps: number;
  eta_sec: number | null;
};

export type ActiveUploadProgress = {
  ep_idx: number;
  file_name: string;
  files_done: number;
  files_total: number;
  uploaded_bytes: number;
  total_bytes: number;
  bytes_per_sec: number;
  active_workers?: number;
};

export type JobProgressEvent = {
  job_id: string;
  status: JobRunStatus;
  overall_pct: number;
  done_episodes: number;
  total_episodes: number;
  failed_episodes: number;
  skipped_episodes: number;
  active: ActiveEpisodeProgress | null;
  upload: ActiveUploadProgress | null;
  episode_states: EpisodeCheckpoint[];
};

export type EpisodeFinishedEvent = {
  job_id: string;
  ep_idx: number;
  status: EpisodePipelineStatus;
  upload_id: string | null;
  master_key: string | null;
  error: string | null;
};

export type StudioLogEvent = {
  job_id: string;
  ep_idx: number | null;
  level: string;
  message: string;
};

export type ResumableJobInfo = {
  job_id: string;
  media_item_id: string;
  media_title: string;
  release_name: string;
  status: JobRunStatus;
  updated_at: string;
  total_episodes: number;
  completed_episodes: number;
  failed_episodes: number;
  remaining_episodes: number;
};

export type StudioStep = 1 | 2 | 3 | 4 | 5 | 6;
