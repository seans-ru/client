import { afterEach, describe, expect, it, vi } from "vitest";
import { createRoom, putHistory } from "../src/api/endpoints";
import {
  normalizeCatalogItem,
  normalizeCatalogList,
  normalizeCatalogResolve,
  normalizeHistoryList,
  normalizeLibraryAdd,
  normalizeRoomDetail,
} from "../src/api/parsing";
import {
  catalogItemBadges,
  catalogItemPlayAction,
  filterCatalogItems,
  formatKpType,
} from "../src/features/catalog/catalogHelpers";
import {
  formatHistoryEntryTitle,
  historyItemTarget,
} from "../src/features/history/historyHelpers";
import {
  isFullBleedRoute,
  matchPlayerRoute,
  parsePlayerRoute,
  ROUTES,
} from "../src/lib/routeResolver";

describe("player & catalog routing (issue #89)", () => {
  it("supports #/catalog, #/player/episode/:id, #/player/source/:id, and legacy #/player/:id", () => {
    expect(ROUTES.catalog).toBe("#/catalog");
    expect(ROUTES.playerEpisode("ep-123")).toBe("#/player/episode/ep-123");
    expect(ROUTES.playerSource("src-456")).toBe("#/player/source/src-456");

    expect(parsePlayerRoute("#/player/episode/ep-123")).toEqual({
      kind: "episode",
      id: "ep-123",
    });
    expect(parsePlayerRoute("#/player/source/src-456")).toEqual({
      kind: "source",
      id: "src-456",
    });
    expect(parsePlayerRoute("#/player/77")).toEqual({
      kind: "legacy",
      id: "77",
    });

    // matchPlayerRoute stays backward-compatible for all valid player hashes.
    expect(matchPlayerRoute("#/player/episode/ep-123")).toBe("ep-123");
    expect(matchPlayerRoute("#/player/source/src-456")).toBe("src-456");
    expect(matchPlayerRoute("#/player/77")).toBe("77");
    expect(matchPlayerRoute("#/player/1/2")).toBeNull();

    expect(isFullBleedRoute("#/player/episode/ep-123")).toBe(true);
    expect(isFullBleedRoute("#/player/source/src-456")).toBe(true);
    expect(isFullBleedRoute(ROUTES.catalog)).toBe(false);
  });
});

describe("catalog & episode API parsing", () => {
  it("normalizes GET /api/catalog items and envelopes", () => {
    const item = normalizeCatalogItem({
      id: "m-1",
      library_item_id: "lib-5",
      title: "Фрирен",
      year: 2023,
      poster_url: "https://img/p.jpg",
      kp_type: "series",
      rating_kp: "8.9",
      in_library: true,
      hls_ready: true,
      max_quality: "1080p",
      has_preview: true,
      available_episode_count: "28",
      source_id: "src-1",
      first_episode_id: "ep-1",
    });
    expect(item).toMatchObject({
      id: "m-1",
      library_item_id: "lib-5",
      title: "Фрирен",
      year: 2023,
      rating_kp: 8.9,
      in_library: true,
      hls_ready: true,
      max_quality: "1080p",
      has_preview: true,
      available_episode_count: 28,
      first_episode_id: "ep-1",
    });
    expect(normalizeCatalogList({ items: [item] })).toHaveLength(1);
    expect(normalizeCatalogList([item])).toHaveLength(1);
    expect(normalizeCatalogList(null)).toEqual([]);
  });

  it("normalizes /api/catalog/resolve, POST /api/library/{id}, and room with episode_id", () => {
    expect(
      normalizeCatalogResolve({
        media_id: "m-1",
        episode_id: "ep-2",
        asset_id: "a-9",
        season: 1,
        episode: 2,
        legacy_task_file_id: null,
      }),
    ).toEqual({
      media_id: "m-1",
      episode_id: "ep-2",
      asset_id: "a-9",
      season: 1,
      episode: 2,
      legacy_task_file_id: null,
    });

    expect(
      normalizeLibraryAdd({ library_item_id: "lib-8", media_item_id: "m-1", status: "ready" }),
    ).toEqual({
      library_item_id: "lib-8",
      media_item_id: "m-1",
      status: "ready",
    });

    const room = normalizeRoomDetail({
      room: {
        id: "r1",
        code: "ABCD2345",
        ws_url: "wss://api/ws/rooms/ABCD2345",
        episode_id: "ep-2",
        media_id: "m-1",
        season: 1,
        episode: 2,
      },
      members: [],
    });
    expect(room.room.episode_id).toBe("ep-2");
    expect(room.room.media_id).toBe("m-1");
    expect(room.room.season).toBe(1);
    expect(room.room.episode).toBe(2);
  });
});

describe("catalog UI helpers", () => {
  const movieHls = normalizeCatalogItem({
    id: "m-movie",
    title: "Интерстеллар",
    year: 2014,
    kp_type: "film",
    hls_ready: true,
    max_quality: "2160p",
    has_preview: true,
    available_episode_count: 1,
    source_id: "src-inter",
  });

  const seriesHls = normalizeCatalogItem({
    id: "m-series",
    title: "Фрирен",
    year: 2023,
    kp_type: "series",
    hls_ready: true,
    max_quality: "1080p",
    has_preview: true,
    available_episode_count: 28,
    first_episode_id: "ep-1",
  });

  it("formats kp_type labels and quality/preview badges", () => {
    expect(formatKpType("film")).toBe("Фильм");
    expect(formatKpType("series")).toBe("Сериал");
    expect(formatKpType("anime")).toBe("Аниме");
    expect(catalogItemBadges(movieHls).map((b) => b.label)).toEqual([
      "2160p",
      "Превью",
      "Фильм",
    ]);
    expect(catalogItemBadges(seriesHls).map((b) => b.label)).toEqual([
      "1080p",
      "Превью",
      "28 сер.",
      "Сериал",
    ]);
  });

  it("builds direct play targets for HLS movies and details link for multi-episode series", () => {
    const movieAction = catalogItemPlayAction(movieHls);
    expect(movieAction.kind).toBe("play");
    expect(movieAction.href).toBe("#/player/source/src-inter");

    const seriesAction = catalogItemPlayAction(seriesHls);
    expect(seriesAction.kind).toBe("details");
    expect(seriesAction.href).toBe("#/media/m-series");
  });

  it("filters catalog items by search query and kp_type", () => {
    expect(filterCatalogItems([movieHls, seriesHls], { kpType: "film" })).toEqual([movieHls]);
    expect(filterCatalogItems([movieHls, seriesHls], { query: "фрир" })).toEqual([seriesHls]);
  });
});

describe("history labels & targets without /api/library", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("builds history titles from media.title + season/episode or file.path", () => {
    const [epRow, fileRow] = normalizeHistoryList([
      {
        history: {
          id: "h1",
          episode_id: "ep-10",
          task_file_id: null,
          season: 1,
          episode: 4,
          position_sec: 300,
          duration_sec: 1440,
          completed: false,
          updated_at: "2026-12-21T10:00:00Z",
        },
        media: { id: "m-1", title: "Фрирен", poster_url: null },
      },
      {
        history: {
          id: "h2",
          task_file_id: 42,
          position_sec: 120,
          duration_sec: 7200,
          completed: false,
          updated_at: "2026-12-21T11:00:00Z",
        },
        media: { id: "m-2", title: "Матрица", poster_url: null },
        file: { id: 42, path: "movies/The.Matrix.1999.mkv" },
      },
    ]);

    expect(epRow.task_file_id).toBeNull();
    expect(formatHistoryEntryTitle(epRow)).toBe("Фрирен · Сезон 1 · Серия 4");
    expect(historyItemTarget(epRow)).toMatchObject({
      mediaId: "m-1",
      episodeId: "ep-10",
      legacyFileId: null,
      season: 1,
      episode: 4,
    });

    expect(formatHistoryEntryTitle(fileRow)).toBe("Матрица · The.Matrix.1999.mkv");
    expect(historyItemTarget(fileRow)).toMatchObject({
      mediaId: "m-2",
      episodeId: null,
      legacyFileId: 42,
    });
  });

  it("sends episode_id payloads for PUT /api/history and POST /api/rooms", async () => {
    const fetchMock = vi.fn(async (url: string, _init?: RequestInit) => {
      if (url.endsWith("/api/history")) {
        return new Response(
          JSON.stringify({
            id: "h-1",
            episode_id: "ep-10",
            task_file_id: null,
            position_sec: 120,
            duration_sec: 1400,
            completed: false,
            updated_at: "2026-12-21T10:00:00Z",
          }),
          { status: 200, headers: { "Content-Type": "application/json" } },
        );
      }
      return new Response(
        JSON.stringify({
          id: "r-1",
          code: "ABCD2345",
          ws_url: "wss://api/ws/rooms/ABCD2345",
        }),
        { status: 200, headers: { "Content-Type": "application/json" } },
      );
    });
    vi.stubGlobal("fetch", fetchMock);

    try {
      await putHistory({
        episodeId: "ep-10",
        sourceId: "asset-1",
        mediaId: "m-1",
        positionSec: 120,
        durationSec: 1400,
      });
      await createRoom({ episodeId: "ep-10" });

      const historyBody = JSON.parse(String(fetchMock.mock.calls[0][1]?.body));
      expect(historyBody).toEqual({
        episode_id: "ep-10",
        source_id: "asset-1",
        media_id: "m-1",
        position_sec: 120,
        duration_sec: 1400,
      });
      expect(historyBody.task_file_id).toBeUndefined();

      const roomBody = JSON.parse(String(fetchMock.mock.calls[1][1]?.body));
      expect(roomBody).toEqual({ episode_id: "ep-10" });
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("never sends both episode_id and task_file_id together (avoids backend 422)", async () => {
    const fetchMock = vi.fn(async (url: string, _init?: RequestInit) => {
      if (url.endsWith("/api/history")) {
        return new Response(
          JSON.stringify({
            id: "h-2",
            episode_id: "ep-10",
            task_file_id: null,
            position_sec: 50,
            duration_sec: 1000,
            completed: false,
            updated_at: "2026-12-21T10:00:00Z",
          }),
          { status: 200, headers: { "Content-Type": "application/json" } },
        );
      }
      return new Response(
        JSON.stringify({ id: "r-2", code: "ABCD2345", ws_url: "wss://api/ws/rooms/ABCD2345" }),
        { status: 201, headers: { "Content-Type": "application/json" } },
      );
    });
    vi.stubGlobal("fetch", fetchMock);

    try {
      await putHistory({
        episodeId: "ep-10",
        taskFileId: 42,
        positionSec: 50,
        durationSec: 1000,
      });
      await createRoom({ episodeId: "ep-10", taskFileId: 42 });

      const historyBody = JSON.parse(String(fetchMock.mock.calls[0][1]?.body));
      expect(historyBody.episode_id).toBe("ep-10");
      expect(historyBody.task_file_id).toBeUndefined();

      const roomBody = JSON.parse(String(fetchMock.mock.calls[1][1]?.body));
      expect(roomBody).toEqual({ episode_id: "ep-10" });
      expect(roomBody.task_file_id).toBeUndefined();
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("extracts season/episode from backend HistoryFile on GET /api/history rows", () => {
    const [row] = normalizeHistoryList([
      {
        history: {
          id: "h-3",
          task_file_id: "tf-7",
          episode_id: null,
          position_sec: 200,
          duration_sec: 1200,
          completed: false,
          updated_at: "2026-12-21T12:00:00Z",
        },
        media: { id: "m-9", title: "Сериал", poster_url: null },
        file: { id: "tf-7", path: "Show.S02E05.mkv", season: 2, episode: 5 },
        progress_pct: 16,
      },
    ]);
    expect(row.season).toBe(2);
    expect(row.episode).toBe(5);
    expect(formatHistoryEntryTitle(row)).toBe("Сериал · Сезон 2 · Серия 5");
  });

  it("maps film/series kp_type cleanly for backend GET /api/catalog and filters backend movie/tv items", async () => {
    const calls: string[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (url: string) => {
        calls.push(url);
        return new Response(JSON.stringify({ items: [], total: 0, limit: 40, offset: 0 }), {
          status: 200,
          headers: { "Content-Type": "application/json" },
        });
      }),
    );

    try {
      const { fetchCatalog } = await import("../src/api/endpoints");
      await fetchCatalog({ scope: "public", kpType: "film" });
      await fetchCatalog({ scope: "public", kpType: "series" });
      await fetchCatalog({ scope: "public", kpType: "anime" });

      expect(new URL(calls[0]).searchParams.get("kp_type")).toBe("movie");
      expect(new URL(calls[1]).searchParams.get("kp_type")).toBe("tv");
      expect(new URL(calls[2]).searchParams.get("kp_type")).toBeNull();
    } finally {
      vi.unstubAllGlobals();
    }

    const backendMovie = normalizeCatalogItem({
      id: "m-real-1",
      title: "Матрица",
      kp_type: "movie",
      hls_ready: true,
      max_quality: "1080p",
      has_preview: true,
      available_episode_count: 1,
    });
    expect(formatKpType("tv")).toBe("Сериал");
    expect(formatKpType("movie")).toBe("Фильм");
    expect(filterCatalogItems([backendMovie], { kpType: "film" })).toEqual([backendMovie]);
    const playAct = catalogItemPlayAction(backendMovie);
    expect(playAct.kind).toBe("play");
    expect(playAct.href).toBe("#/player/source/m-real-1");
  });
});
