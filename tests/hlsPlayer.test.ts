import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  normalizePlayback,
  normalizePlaybackScrubPreview,
  type PlaybackAudioTrack,
  type PlaybackSubtitleTrack,
} from "../src/api/playback";
import { resolvePlaybackMode, seekLimitFromPlayback } from "../src/features/player/progressiveHelpers";
import { normalizeHlsRefreshToken } from "../src/api/parsing";
import {
  audioPrefKey,
  DEFAULT_HLS_QUALITY,
  findHlsVariantByKey,
  loadHlsQuality,
  migrateAudioPreference,
  normalizeIso639Lang,
  resolveHlsBitrateForVariants,
  resolveMpvAudioTrackId,
  resolveMpvSubtitleTrackId,
  saveHlsQuality,
  selectExternalSubUrls,
  sortHlsVariantsDesc,
} from "../src/features/player/audioTrackHelpers";
import type { PlayerTrack } from "../src/features/player/playerTypes";
import {
  HlsRefreshController,
  MAX_HLS_REFRESH_ATTEMPTS,
} from "../src/features/player/useHlsUrlRefresh";
import {
  clampCanvasRenderSize,
  FrameStreamParser,
} from "../src/features/player/frameSink";
import { resolveNextEpisode } from "../src/features/player/extensions/autoNext";
import { findCurrentEpisode, nextPlayableEpisodeForTarget } from "../src/features/player/episodeHelpers";

function mpvTrack(partial: Partial<PlayerTrack> & { id: number; kind: string }): PlayerTrack {
  return {
    title: "",
    lang: "",
    codec: "",
    selected: false,
    external: false,
    ...partial,
  };
}

describe("HLS playback parsing and mode", () => {
  it("parses hls master_url, variants, scrub_preview, and episode_id", () => {
    const pb = normalizePlayback({
      media_id: "m-42",
      episode_id: "ep-99",
      source_id: "asset-7",
      mode: "hls",
      title: "Frieren",
      kind: "series",
      season: 1,
      episode: 3,
      duration_ms: 1420000,
      video: { size_bytes: 0, container: "fmp4", url: null, primary: true },
      hls: {
        asset_id: "asset-7",
        master_url: "https://api.seeans.ru/api/media/m-42/hls/master.m3u8?asset=asset-7&st=tok",
        format: "hls",
        token_expires_in: 14400,
        variants: [
          { id: "480p", label: "480p", width: 854, height: 480, bandwidth: 1400000 },
          { id: "1080p", label: "1080p", width: 1920, height: 1080, bandwidth: 5200000, default: true },
        ],
      },
      scrub_preview: {
        version: 1,
        tile_width: 320,
        tile_height: 180,
        cols: 5,
        rows: 5,
        interval_sec: 10,
        count: 143,
        atlases: [
          { index: 0, url: "https://s3/a/sprite_000.jpg?sig=1" },
          { index: 1, url: "https://s3/a/sprite_001.jpg?sig=2" },
        ],
      },
      audio_tracks: [
        {
          id: "ru_dub",
          language: "ru",
          flags: ["dub"],
          label: "Дубляж (AniLibria)",
          embedded: true,
          hls_track_id: "ru_dub",
        },
      ],
      subtitle_tracks: [
        {
          id: "ru_full",
          language: "ru",
          label: "Русские (полные)",
          embedded: false,
          format: "ass",
          url: "https://s3/a/subs/ru_full/subtitles.ass?sig=1",
        },
      ],
      stream: null,
    });

    expect(pb.mode).toBe("hls");
    expect(pb.episode_id).toBe("ep-99");
    expect(pb.source_id).toBe("asset-7");
    expect(pb.hls?.master_url).toContain("master.m3u8");
    expect(pb.hls?.variants).toHaveLength(2);
    expect(pb.hls?.variants[1]).toMatchObject({
      id: "1080p",
      width: 1920,
      height: 1080,
      bandwidth: 5200000,
      default: true,
    });
    expect(pb.scrub_preview?.atlases).toHaveLength(2);
    expect(pb.subtitle_tracks[0].label).toBe("Русские (полные)");
    expect(pb.subtitle_tracks[0].format).toBe("ass");
    expect(pb.subtitle_tracks[0].embedded).toBe(false);

    // HLS always resolves to VOD mode with unrestricted seek.
    expect(resolvePlaybackMode(pb.stream, pb.video, pb.hls)).toBe("vod");
    const limit = seekLimitFromPlayback(pb.stream, pb.video, pb.hls);
    expect(limit.seekableRatio).toBe(1);
    expect(limit.durationSec).toBe(1420);
  });

  it("normalizes hls refresh-token payload and scrub preview tolerantly", () => {
    const refreshed = normalizeHlsRefreshToken({
      master_url: "https://api/master.m3u8?st=fresh",
      asset_id: "asset-7",
      episode_id: "ep-99",
      expires_in: 14400,
      scrub_preview: {
        tile_width: 320,
        tile_height: 180,
        cols: 5,
        rows: 5,
        interval_sec: 10,
        count: 30,
        atlases: [{ url: "https://s3/sprite_000.jpg" }],
      },
    });
    expect(refreshed.master_url).toContain("st=fresh");
    expect(refreshed.expires_in).toBe(14400);
    expect(refreshed.scrub_preview?.atlases[0].url).toBe("https://s3/sprite_000.jpg");
    expect(normalizePlaybackScrubPreview({ atlases: [] })).toBeNull();
  });

  it("matches real seans backend media_catalog.py HLS playback shape (release.asset_id, ass_url without embedded, slug audio)", () => {
    const pb = normalizePlayback({
      media_id: "11111111-1111-1111-1111-111111111111",
      episode_id: "22222222-2222-2222-2222-222222222222",
      mode: "hls",
      title: "Frieren",
      kind: "series",
      season: 1,
      episode: 1,
      duration_ms: 1421000,
      video: null,
      stream: null,
      release: {
        asset_id: "33333333-3333-3333-3333-333333333333",
        source: "admin",
        quality: "1080p",
      },
      releases: [
        {
          asset_id: "33333333-3333-3333-3333-333333333333",
          source: "admin",
          quality: "1080p",
          is_default: true,
        },
      ],
      hls: {
        master_url:
          "https://api.seeans.ru/api/media/11111111-1111-1111-1111-111111111111/hls/master.m3u8?asset=33333333-3333-3333-3333-333333333333&st=tok123",
        token: "tok123",
        token_expires_in: 14400,
        variants: [
          { name: "1080p", width: 1920, height: 1080, bandwidth: 5000000, codecs: "avc1.640028" },
        ],
      },
      audio_tracks: [
        {
          id: "a-uuid-1",
          slug: "ru_dub",
          language: "ru",
          flags: ["dub"],
          label: "Дубляж",
          is_default: true,
          embedded: false,
          hls_url: "https://api.seeans.ru/api/media/1/hls/audio/ru_dub/index.m3u8?asset=3&st=tok123",
          url: null,
        },
      ],
      subtitle_tracks: [
        {
          id: "s-uuid-1",
          slug: "ru_full",
          language: "ru",
          flags: [],
          label: "Русские (полные)",
          is_default: true,
          is_forced: false,
          vtt_url: "https://s3/subtitles.vtt?sig=1",
          ass_url: "https://s3/subtitles.ass?sig=2",
          srt_url: null,
          url: "https://s3/subtitles.ass?sig=2",
        },
      ],
    });

    expect(pb.asset_id).toBe("33333333-3333-3333-3333-333333333333");
    expect(pb.source_id).toBe("33333333-3333-3333-3333-333333333333");
    expect(pb.hls?.asset_id).toBe("33333333-3333-3333-3333-333333333333");
    // Server HLS subtitle omits `embedded` but provides presigned ass_url -> must be external!
    expect(pb.subtitle_tracks[0].embedded).toBe(false);
    expect(pb.subtitle_tracks[0].format).toBe("ass");
    expect(selectExternalSubUrls(pb.subtitle_tracks)).toEqual(["https://s3/subtitles.ass?sig=2"]);
    expect(pb.audio_tracks[0].hls_track_id).toBe("ru_dub");
  });
});

describe("refreshHlsToken query contract", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("sends asset/episode_id/season/episode as query parameters (not JSON body)", async () => {
    const calls: Array<{ url: string; init?: RequestInit }> = [];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (url: string, init?: RequestInit) => {
        calls.push({ url, init });
        return new Response(
          JSON.stringify({
            token: "fresh-tok",
            token_expires_in: 14400,
            asset_id: "asset-9",
            master_url: "https://api.seeans.ru/api/media/m-1/hls/master.m3u8?asset=asset-9&st=fresh-tok",
          }),
          { status: 200, headers: { "Content-Type": "application/json" } },
        );
      }),
    );

    const { refreshHlsToken } = await import("../src/api/endpoints");
    const res = await refreshHlsToken("m-1", {
      assetId: "asset-9",
      episodeId: "ep-4",
      season: 2,
      episode: 4,
    });
    expect(res.master_url).toContain("st=fresh-tok");
    expect(calls).toHaveLength(1);
    const parsed = new URL(calls[0].url);
    expect(parsed.pathname).toBe("/api/media/m-1/hls/refresh-token");
    expect(parsed.searchParams.get("asset")).toBe("asset-9");
    expect(parsed.searchParams.get("episode_id")).toBe("ep-4");
    expect(parsed.searchParams.get("season")).toBe("2");
    expect(parsed.searchParams.get("episode")).toBe("4");
    expect(calls[0].init?.body).toBeUndefined();
  });
});

describe("HlsRefreshController", () => {
  it("limits consecutive refresh retries to 3, prevents overlap, and resets on file_loaded", () => {
    const ctrl = new HlsRefreshController(MAX_HLS_REFRESH_ATTEMPTS);
    expect(ctrl.tryBegin()).toEqual({ ok: true, attempt: 1 });
    // Overlapping refresh must be ignored while in flight.
    expect(ctrl.tryBegin()).toEqual({ ok: false, reason: "in_flight" });
    ctrl.finish();

    expect(ctrl.tryBegin()).toEqual({ ok: true, attempt: 2 });
    ctrl.finish();

    expect(ctrl.tryBegin()).toEqual({ ok: true, attempt: 3 });
    ctrl.finish();

    // 4th attempt is exhausted.
    expect(ctrl.tryBegin()).toEqual({ ok: false, reason: "exhausted" });

    // Successful file_loaded resets the budget.
    ctrl.markFileLoaded();
    expect(ctrl.attemptCount).toBe(0);
    expect(ctrl.tryBegin()).toEqual({ ok: true, attempt: 1 });
    ctrl.finish();

    // Reset also clears counters.
    ctrl.reset();
    expect(ctrl.attemptCount).toBe(0);
    expect(ctrl.isInFlight).toBe(false);
  });
});

describe("resolveMpvAudioTrackId & resolveMpvSubtitleTrackId", () => {
  const apiAudio: PlaybackAudioTrack[] = [
    { id: "a-ru", language: "ru", flags: ["dub"], label: "Дубляж (AniLibria)", embedded: true },
    { id: "a-ja", language: "ja", flags: ["original"], label: "Оригинал", embedded: true },
    { id: "a-ext", language: "ru", flags: ["voice"], title: "Многоголосый", embedded: false, url: "https://s3/a1.m4a" },
  ];

  it("resolves embedded HLS tracks by title, language + flags, and external index", () => {
    const mpvTracks: PlayerTrack[] = [
      mpvTrack({ id: 1, kind: "video" }),
      mpvTrack({ id: 1, kind: "audio", title: "Дубляж (AniLibria)", lang: "rus", external: false }),
      mpvTrack({ id: 2, kind: "audio", title: "Japanese Original", lang: "jpn", external: false }),
      mpvTrack({ id: 3, kind: "audio", title: "Многоголосый", lang: "ru", external: true }),
    ];

    expect(resolveMpvAudioTrackId(apiAudio[0], apiAudio, mpvTracks)).toBe(1);
    expect(resolveMpvAudioTrackId(apiAudio[1], apiAudio, mpvTracks)).toBe(2);
    expect(resolveMpvAudioTrackId(apiAudio[2], apiAudio, mpvTracks)).toBe(3);
  });

  it("matches by positional index when external titles are absent", () => {
    const mpvTracks: PlayerTrack[] = [
      mpvTrack({ id: 1, kind: "audio", title: "", lang: "", external: false }),
      mpvTrack({ id: 2, kind: "audio", title: "", lang: "", external: true }),
    ];
    expect(resolveMpvAudioTrackId(apiAudio[2], apiAudio, mpvTracks)).toBe(2);
    expect(resolveMpvAudioTrackId(apiAudio[0], apiAudio, mpvTracks)).toBe(1);
  });

  it("never returns 0 (mute) when unmatched or no audio tracks exist", () => {
    expect(resolveMpvAudioTrackId(apiAudio[0], apiAudio, [])).toBeNull();
    const ambiguous: PlayerTrack[] = [
      mpvTrack({ id: 1, kind: "audio", title: "Track A", lang: "fr", external: false }),
      mpvTrack({ id: 2, kind: "audio", title: "Track B", lang: "de", external: false }),
    ];
    const target: PlaybackAudioTrack = {
      id: "a-en",
      language: "en",
      flags: ["original"],
      embedded: true,
      mpv_track_id: 0,
      track_index: 0,
    };
    expect(resolveMpvAudioTrackId(target, [target], ambiguous)).toBeNull();
  });

  it("resolves mpv subtitle tracks and never returns 0", () => {
    const apiSubs: PlaybackSubtitleTrack[] = [
      { id: "s1", language: "ru", label: "Русские (полные)", embedded: true },
      { id: "s2", language: "en", label: "English SDH", embedded: false, url: "https://s3/s2.ass" },
    ];
    const mpvSubs: PlayerTrack[] = [
      mpvTrack({ id: 1, kind: "sub", title: "Русские (полные)", lang: "ru", external: false }),
      mpvTrack({ id: 2, kind: "sub", title: "English SDH", lang: "eng", external: true }),
    ];
    expect(resolveMpvSubtitleTrackId(apiSubs[0], apiSubs, mpvSubs)).toBe(1);
    expect(resolveMpvSubtitleTrackId(apiSubs[1], apiSubs, mpvSubs)).toBe(2);
    expect(resolveMpvSubtitleTrackId(apiSubs[0], apiSubs, [])).toBeNull();
    expect(normalizeIso639Lang("jpn")).toBe("ja");
    expect(normalizeIso639Lang("rus")).toBe("ru");
  });
});

describe("selectExternalSubUrls format preference", () => {
  it("prefers .ass > .ssa > .srt > .vtt per external subtitle track", () => {
    const subs: PlaybackSubtitleTrack[] = [
      { id: "s-ru-vtt", language: "ru", label: "Русские", embedded: false, format: "vtt", url: "https://s3/ru.vtt?sig=1" },
      { id: "s-en-srt", language: "en", label: "English", embedded: false, url: "https://s3/en.srt?sig=2" },
      { id: "s-ru-ass", language: "ru", label: "Русские", embedded: false, format: "ass", url: "https://s3/ru.ass?sig=3" },
      { id: "s-ru-ssa", language: "ru", label: "Русские", embedded: false, format: "ssa", url: "https://s3/ru.ssa?sig=4" },
      { id: "s-embedded", language: "ja", label: "Встроенные", embedded: true, url: undefined },
    ];
    expect(selectExternalSubUrls(subs)).toEqual([
      "https://s3/ru.ass?sig=3",
      "https://s3/en.srt?sig=2",
    ]);
  });
});

describe("audio preference read-through migration", () => {
  const store = new Map<string, string>();

  beforeEach(() => {
    store.clear();
    vi.stubGlobal("localStorage", {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => store.set(k, v),
      removeItem: (k: string) => store.delete(k),
    });
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("uses seans.audio.ep.{mediaId}.{episodeId} and migrates legacy episode keys lazily", () => {
    const canonical = audioPrefKey({ kind: "episode", mediaId: "m1", episodeId: "ep-1" });
    const legacy = audioPrefKey({ kind: "episode", mediaId: "m1", fileId: "f-99" });
    expect(canonical).toBe("seans.audio.ep.m1.ep-1");
    expect(legacy).toBe("seans.audio.episode.m1.f-99");

    localStorage.setItem(legacy, "a-dub");
    expect(migrateAudioPreference(canonical, [legacy])).toBe("a-dub");
    // Lazily copied into the canonical key!
    expect(localStorage.getItem(canonical)).toBe("a-dub");
  });

  it("defaults HLS quality to max (not 240p-first no), migrates legacy no, and resolves variant labels to exact bps", () => {
    const variants = [
      { id: "240p", label: "240p", width: 564, height: 240, bandwidth: 542738 },
      { id: "1080p", label: "1080p", width: 1920, height: 816, bandwidth: 4044418 },
      { id: "480p", label: "480p", width: 1130, height: 480, bandwidth: 1134926 },
      { id: "720p", label: "720p", width: 1694, height: 720, bandwidth: 2406533 },
    ];

    expect(loadHlsQuality()).toBe(DEFAULT_HLS_QUALITY);

    // Legacy "no" stored by previous version migrates to "max" so player never opens at 240p.
    localStorage.setItem("seans.player.hlsQuality", "no");
    expect(loadHlsQuality()).toBe("max");

    // Named variant persists and resolves to exact bandwidth of current asset.
    saveHlsQuality("720p");
    expect(loadHlsQuality()).toBe("720p");
    expect(resolveHlsBitrateForVariants("720p", variants)).toBe("2406533");
    expect(resolveHlsBitrateForVariants("1080p", variants)).toBe("4044418");
    expect(resolveHlsBitrateForVariants("max", variants)).toBe("max");
    expect(resolveHlsBitrateForVariants("no", variants)).toBe("max");

    // Legacy numeric bps from another release falls back safely to max instead of picking wrong rung.
    expect(resolveHlsBitrateForVariants("9999999", variants)).toBe("max");
    // Legacy numeric bps matching current release resolves to exact bps.
    expect(resolveHlsBitrateForVariants("2406533", variants)).toBe("2406533");

    expect(sortHlsVariantsDesc(variants).map((v) => v.id)).toEqual([
      "1080p",
      "720p",
      "480p",
      "240p",
    ]);
    expect(findHlsVariantByKey("1080p", variants)?.bandwidth).toBe(4044418);
    expect(findHlsVariantByKey("1134926", variants)?.id).toBe("480p");
  });
});

describe("clampCanvasRenderSize & FrameStreamParser", () => {
  it("caps DPR at 1.5 and uniformly clamps to 1920x1080 with even dimensions", () => {
    const r4k = clampCanvasRenderSize(3840, 2160, 2.0, 1.5, 1920, 1080);
    expect(r4k.width).toBe(1920);
    expect(r4k.height).toBe(1080);
    expect(r4k.effectiveDpr).toBe(1.5);

    const rSmall = clampCanvasRenderSize(640, 360, 2.0, 1.5, 1920, 1080);
    expect(rSmall.width).toBe(960);
    expect(rSmall.height).toBe(540);
    expect(rSmall.effectiveDpr).toBe(1.5);

    const rUltraWide = clampCanvasRenderSize(2560, 1080, 1.5, 1.5, 1920, 1080);
    expect(rUltraWide.width).toBe(1920);
    expect(rUltraWide.height).toBeLessThanOrEqual(1080);
    expect(rUltraWide.width % 2).toBe(0);
    expect(rUltraWide.height % 2).toBe(0);
  });

  it("parses split chunks and multi-frame chunks without losing alignment", () => {
    const makeWireFrame = (w: number, h: number, pts: number, fill: number) => {
      const px = w * h * 4;
      const out = new Uint8Array(24 + px);
      const view = new DataView(out.buffer);
      view.setUint32(0, w, true);
      view.setUint32(4, h, true);
      view.setFloat64(8, pts, true);
      view.setUint32(16, px, true);
      out.fill(fill, 24);
      return out;
    };

    const f1 = makeWireFrame(2, 2, 1.0, 11);
    const f2 = makeWireFrame(2, 2, 2.0, 22);
    const combined = new Uint8Array(f1.length + f2.length);
    combined.set(f1, 0);
    combined.set(f2, f1.length);

    const parser = new FrameStreamParser();
    const received: Array<{ w: number; h: number; pts: number; p0: number }> = [];

    // Feed in awkward partial chunks crossing both header and pixel boundaries.
    parser.pushChunk(combined.subarray(0, 10), (f) =>
      received.push({ w: f.width, h: f.height, pts: f.pts, p0: f.pixels[0] }),
    );
    expect(received).toHaveLength(0);

    parser.pushChunk(combined.subarray(10, f1.length + 5), (f) =>
      received.push({ w: f.width, h: f.height, pts: f.pts, p0: f.pixels[0] }),
    );
    expect(received).toEqual([{ w: 2, h: 2, pts: 1.0, p0: 11 }]);

    parser.pushChunk(combined.subarray(f1.length + 5), (f) =>
      received.push({ w: f.width, h: f.height, pts: f.pts, p0: f.pixels[0] }),
    );
    expect(received).toEqual([
      { w: 2, h: 2, pts: 1.0, p0: 11 },
      { w: 2, h: 2, pts: 2.0, p0: 22 },
    ]);
  });
});

describe("episode helpers & autoNext without /api/library", () => {
  const catalog = {
    kind: "series" as const,
    files: [
      { id: "ep-1", season: 1, episode: 1, has_primary_video: true },
      { id: "ep-2", season: 1, episode: 2, has_primary_video: true },
      { id: "ep-3", season: 1, episode: 3, has_primary_video: true },
    ],
  };

  it("finds current and next episodes by episodeId or season/episode", () => {
    expect(findCurrentEpisode(catalog, { episodeId: "ep-2" })?.id).toBe("ep-2");
    expect(findCurrentEpisode(catalog, { season: 1, episode: 2 })?.id).toBe("ep-2");
    expect(nextPlayableEpisodeForTarget(catalog, { episodeId: "ep-2" })?.id).toBe("ep-3");
    expect(nextPlayableEpisodeForTarget(catalog, { episodeId: "ep-3" })).toBeNull();
  });

  it("resolves next episode directly from mediaId + episodeId without calling /api/library", async () => {
    const calls: string[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (url: string) => {
        calls.push(url);
        if (url.includes("/episodes")) {
          return new Response(
            JSON.stringify({
              media_id: "m-1",
              title: "Show",
              kind: "series",
              episodes: [
                { episode_id: "ep-1", season: 1, episode: 1, title: "E01" },
                { episode_id: "ep-2", season: 1, episode: 2, title: "E02" },
              ],
            }),
            { status: 200, headers: { "Content-Type": "application/json" } },
          );
        }
        if (url.includes("/api/history")) {
          return new Response(
            JSON.stringify([
              {
                history: {
                  id: "h1",
                  episode_id: "ep-2",
                  task_file_id: null,
                  position_sec: 1400,
                  duration_sec: 1420,
                  completed: true,
                  updated_at: "2026-12-21T00:00:00Z",
                },
              },
            ]),
            { status: 200, headers: { "Content-Type": "application/json" } },
          );
        }
        return new Response("not found", { status: 404 });
      }),
    );

    try {
      const next = await resolveNextEpisode({
        mediaId: "m-1",
        episodeId: "ep-1",
        season: 1,
        episode: 1,
      });
      expect(next).toMatchObject({
        episodeId: "ep-2",
        mediaId: "m-1",
        season: 1,
        episode: 2,
        watched: true,
      });
      expect(calls.some((u) => u.includes("/api/library"))).toBe(false);
    } finally {
      vi.unstubAllGlobals();
    }
  });
});
