import { describe, expect, it } from "vitest";
import {
  normalizeAdminMediaAssets,
  normalizeAdminMediaList,
} from "../src/api/admin";
import {
  autoSelectProfile,
  buildEditableEpisodes,
  buildStudioJobSpec,
  detectDuplicateEpisodeIds,
  estimateStorage,
  pickDefaultEncoder,
} from "../src/features/studio/studioHelpers";
import type {
  EncoderPresetConfig,
  ExistingCheckResponse,
  ProbeBatchResult,
  ScanResult,
} from "../src/features/studio/types";

const baseScan: ScanResult = {
  root_path: "D:/Anime/Frieren",
  mode: "series",
  detected_release_group: "SubsPlease",
  skipped_samples: [],
  artwork: [],
  episodes: [
    {
      id: "ep_1",
      primary_video_path: "D:/Anime/Frieren/01.mkv",
      relative_path: "01.mkv",
      file_name: "[SubsPlease] Frieren - 01 [1080p].mkv",
      size_bytes: 1_200_000_000,
      src_fingerprint: "abc",
      parsed_title: "Frieren",
      release_group: "SubsPlease",
      quality: "1080p",
      season: 1,
      episode: 1,
      episode_end: null,
      is_pack: false,
      version: 1,
      folder_hints: { language: "ja", kind: "orig", label: "", flags: [], confidence: 70 },
      external_audio: [
        {
          path: "D:/Anime/Frieren/Voices/AniLibria/01.flac",
          file_name: "01.flac",
          size_bytes: 40_000_000,
          extension: "flac",
          hints: { language: "ru", kind: "dub", label: "Дубляж (AniLibria)", flags: ["dub"], confidence: 95 },
        },
      ],
      external_subtitles: [
        {
          path: "D:/Anime/Frieren/Subs/01.ass",
          file_name: "01.ass",
          size_bytes: 80_000,
          extension: "ass",
          hints: { language: "ru", kind: "full", label: "Полные", flags: [], confidence: 80 },
        },
      ],
      external_fonts: [],
      alt_video_candidates: [],
    },
    {
      id: "ep_2",
      primary_video_path: "D:/Anime/Frieren/02.mkv",
      relative_path: "02.mkv",
      file_name: "[SubsPlease] Frieren - 02 [1080p].mkv",
      size_bytes: 1_200_000_000,
      src_fingerprint: "def",
      parsed_title: "Frieren",
      release_group: "SubsPlease",
      quality: "1080p",
      season: 1,
      episode: 2,
      episode_end: null,
      is_pack: false,
      version: 1,
      folder_hints: { language: "ja", kind: "orig", label: "", flags: [], confidence: 70 },
      external_audio: [],
      external_subtitles: [],
      external_fonts: [],
      alt_video_candidates: [],
    },
  ],
};

const probeBatch: ProbeBatchResult = {
  results: [
    {
      id: "ep_1",
      probe: {
        path: "D:/Anime/Frieren/01.mkv",
        duration_sec: 1420,
        size_bytes: 1_200_000_000,
        container_name: "matroska",
        bitrate: 6800000,
        video_streams: [
          {
            index: 0,
            codec_name: "hevc",
            profile: "Main 10",
            level: 120,
            width: 1920,
            height: 1080,
            r_frame_rate: "24000/1001",
            avg_frame_rate: "24000/1001",
            fps: 23.976,
            is_vfr: false,
            suggested_cfr: "24000/1001",
            sample_aspect_ratio: "1:1",
            sar_num: 1,
            sar_den: 1,
            dar: 16 / 9,
            pix_fmt: "yuv420p10le",
            is_10bit: true,
            color_space: "bt2020nc",
            color_transfer: "bt709",
            color_primaries: "bt2020",
            color_range: "tv",
            hdr_kind: "sdr",
            bitrate: 6000000,
          },
        ],
        audio_streams: [
          {
            index: 1,
            codec_name: "aac",
            channels: 2,
            channel_layout: "stereo",
            sample_rate: 48000,
            language: "jpn",
            title: "Japanese",
            bitrate: 192000,
            is_default: true,
          },
        ],
        subtitle_streams: [
          {
            index: 2,
            codec_name: "ass",
            language: "eng",
            title: "Signs",
            is_default: false,
            is_forced: true,
            is_bitmap: false,
          },
        ],
        attachments: [
          { index: 3, filename: "NotoSans.ttf", mimetype: "font/ttf", size_bytes: 500_000 },
        ],
        chapters: [],
      },
      external_audio_probes: [],
      alt_video_probes: [],
      error: null,
    },
    {
      id: "ep_2",
      probe: {
        path: "D:/Anime/Frieren/02.mkv",
        duration_sec: 1420,
        size_bytes: 1_200_000_000,
        container_name: "matroska",
        bitrate: 6800000,
        video_streams: [
          {
            index: 0,
            codec_name: "hevc",
            profile: "Main 10",
            level: 120,
            width: 1920,
            height: 1080,
            r_frame_rate: "24000/1001",
            avg_frame_rate: "24000/1001",
            fps: 23.976,
            is_vfr: false,
            suggested_cfr: "24000/1001",
            sample_aspect_ratio: "1:1",
            sar_num: 1,
            sar_den: 1,
            dar: 16 / 9,
            pix_fmt: "yuv420p10le",
            is_10bit: true,
            color_space: "bt2020nc",
            color_transfer: "bt709",
            color_primaries: "bt2020",
            color_range: "tv",
            hdr_kind: "sdr",
            bitrate: 6000000,
          },
        ],
        audio_streams: [],
        subtitle_streams: [],
        attachments: [],
        chapters: [],
      },
      external_audio_probes: [],
      alt_video_probes: [],
      error: null,
    },
  ],
};

describe("studioHelpers", () => {
  it("merges scan + probe + existing S3 check into editable episodes", () => {
    const existing: ExistingCheckResponse = {
      media_id: "m1",
      assets: [
        {
          episode_id: "ep-db-2",
          asset_id: "asset-2",
          season: 1,
          episode: 2,
          quality: "1080p",
          status: "ready",
          source: "worker",
          total_size_bytes: 900_000_000,
        },
      ],
    };

    const rows = buildEditableEpisodes(baseScan, probeBatch, existing, 160);
    expect(rows).toHaveLength(2);
    expect(rows[0].enabled).toBe(true);
    expect(rows[0].audio_tracks).toHaveLength(2);
    expect(rows[0].audio_tracks[0].slug).toBe("ja_orig");
    expect(rows[0].audio_tracks[1].slug).toBe("ru_dub");
    expect(rows[0].subtitle_tracks).toHaveLength(2);
    expect(rows[0].font_names).toContain("NotoSans.ttf");
    expect(autoSelectProfile(rows)).toBe("anime_10bit");

    expect(rows[1].in_s3_asset_id).toBe("asset-2");
    expect(rows[1].warnings.some((w) => w.includes("Уже в S3"))).toBe(true);
  });

  it("detects duplicate episode pairs and estimates storage within bounded SSD cache", () => {
    const dupes = detectDuplicateEpisodeIds([
      { id: "a", enabled: true, season: 1, episode: 1 },
      { id: "b", enabled: true, season: 1, episode: 1 },
      { id: "c", enabled: false, season: 1, episode: 1 },
      { id: "d", enabled: true, season: 1, episode: 2 },
    ]);
    expect(Array.from(dupes).sort()).toEqual(["a", "b"]);

    const cfg: EncoderPresetConfig = {
      video_encoder: "h264_nvenc",
      video_profile: "sdr",
      keep_10bit_hevc: false,
      cpu_preset: "medium",
      segment_duration_sec: 8,
      pack_byterange: true,
      audio_bitrate_kbps: 160,
      encode_concurrency: 1,
      upload_concurrency: 6,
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

    const est = estimateStorage(
      [
        { enabled: true, duration_sec: 1440, height: 1080 },
        { enabled: true, duration_sec: 1440, height: 1080 },
        { enabled: true, duration_sec: 1440, height: 1080 },
      ],
      cfg,
    );
    expect(est.totalS3Bytes).toBeGreaterThan(est.peakSsdCacheBytes);
    expect(est.peakSsdCacheBytes).toBeLessThan(est.totalS3Bytes);

    const picked = pickDefaultEncoder(
      [
        {
          name: "libx264",
          label: "CPU",
          is_gpu: false,
          is_hevc: false,
          compiled_in: true,
          smoke_ok: true,
          detail: null,
        },
        {
          name: "h264_nvenc",
          label: "NVENC",
          is_gpu: true,
          is_hevc: false,
          compiled_in: true,
          smoke_ok: true,
          detail: null,
        },
      ],
    );
    expect(picked).toBe("h264_nvenc");
  });

  it("builds a valid StudioJobSpec and normalizes admin API responses", () => {
    const rows = buildEditableEpisodes(baseScan, probeBatch, null);
    const cfg: EncoderPresetConfig = {
      video_encoder: "libx264",
      video_profile: "anime_10bit",
      keep_10bit_hevc: false,
      cpu_preset: "medium",
      segment_duration_sec: 8,
      pack_byterange: true,
      audio_bitrate_kbps: 160,
      encode_concurrency: 1,
      upload_concurrency: 6,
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
    const spec = buildStudioJobSpec({
      mediaItemId: "media-1",
      mediaTitle: "Frieren",
      baseUrl: "https://api.seeans.ru",
      authToken: "jwt-tok",
      releaseName: "SubsPlease 1080p",
      releaseGroup: "SubsPlease",
      customFfmpegPath: null,
      config: cfg,
      episodes: rows,
    });
    expect(spec.episodes).toHaveLength(2);
    expect(spec.episodes[0].audio_tracks).toHaveLength(2);

    const media = normalizeAdminMediaList({
      items: [{ id: "m1", title: "Frieren", is_public: true, qualities: ["1080p"] }],
    });
    expect(media[0].is_public).toBe(true);
    expect(media[0].qualities).toEqual(["1080p"]);

    const assets = normalizeAdminMediaAssets({
      media_id: "m1",
      title: "Frieren",
      is_public: true,
      episodes: [
        {
          episode_id: "ep-uuid-1",
          season: 1,
          episode: 1,
          assets: [
            {
              id: "a1",
              status: "ready",
              quality: "1080p",
              total_size_bytes: "12345",
              published_at: "2026-12-21T10:00:00Z",
              variants: [{ name: "240p", height: 240 }, { name: "1080p", height: 1080 }],
              audio_tracks: [{ slug: "ru_dub", language: "ru" }],
              subtitle_tracks: [{ slug: "ru_full", language: "ru" }],
            },
          ],
        },
      ],
    });
    expect(assets.media_item_id).toBe("m1");
    expect(assets.episodes[0].id).toBe("ep-uuid-1");
    expect(assets.episodes[0].assets[0].episode_id).toBe("ep-uuid-1");
    expect(assets.episodes[0].assets[0].total_size_bytes).toBe(12345);
    expect(assets.episodes[0].assets[0].variants).toEqual(["240p", "1080p"]);
    expect(assets.episodes[0].assets[0].audio_tracks).toEqual(["ru_dub"]);
    expect(assets.episodes[0].assets[0].subtitle_tracks).toEqual(["ru_full"]);
    expect(assets.episodes[0].assets[0].created_at).toBe("2026-12-21T10:00:00Z");
  });
});
