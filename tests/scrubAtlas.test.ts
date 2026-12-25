import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { PlaybackScrubPreview } from "../src/api/playback";
import { DEFAULT_SNAPSHOT } from "../src/features/player/playerTypes";
import {
  resolveAtlasTile,
  resolveScrubPreviewMode,
  shouldCaptureLocalPreview,
} from "../src/features/player/extensions/scrubPreviewPolicy";
import { scrubPreview } from "../src/features/player/extensions/scrubPreview";
import {
  createExtensionRuntime,
  type ExtensionRuntimeDeps,
} from "../src/features/player/extensions/registry";
import { createExtensionStorage } from "../src/features/player/extensions/storage";

const SAMPLE_ATLAS: PlaybackScrubPreview = {
  version: 1,
  tile_width: 320,
  tile_height: 180,
  cols: 5,
  rows: 5,
  interval_sec: 10,
  count: 60, // 3 atlases: 0..24, 25..49, 50..59
  atlases: [
    { index: 0, url: "https://s3/p/sprite_000.jpg?sig=0" },
    { index: 1, url: "https://s3/p/sprite_001.jpg?sig=1" },
    { index: 2, url: "https://s3/p/sprite_002.jpg?sig=2" },
  ],
};

function makeDeps(overrides: Partial<ExtensionRuntimeDeps> = {}): ExtensionRuntimeDeps {
  return {
    transport: {
      play: async () => {},
      pause: async () => {},
      togglePause: async () => {},
      seek: async () => {},
      setSpeed: async () => {},
      setVolume: async () => {},
      setMute: async () => {},
      setFullscreen: async () => {},
    },
    getSnapshot: () => DEFAULT_SNAPSHOT,
    mpv: {
      getProperty: async () => "",
      setProperty: async () => {},
      command: async () => null,
    },
    frames: { subscribe: () => () => {} },
    storageFor: (extId) => createExtensionStorage(extId),
    setChromeHidden: () => {},
    ...overrides,
  };
}

describe("resolveAtlasTile (server sprite atlas math)", () => {
  it("resolves first, middle, last, and cross-atlas tiles accurately", () => {
    // Tile 0: atlas 0, col 0, row 0
    expect(resolveAtlasTile(SAMPLE_ATLAS, 0)).toMatchObject({
      atlasIdx: 0,
      col: 0,
      row: 0,
      offsetX: 0,
      offsetY: 0,
      tileIdx: 0,
      tileWidth: 320,
      tileHeight: 180,
      atlasWidth: 1600,
      atlasHeight: 900,
    });

    // Tile 7 (70s): atlas 0, row 1, col 2
    expect(resolveAtlasTile(SAMPLE_ATLAS, 70)).toMatchObject({
      atlasIdx: 0,
      col: 2,
      row: 1,
      offsetX: -640,
      offsetY: -180,
      tileIdx: 7,
    });

    // Tile 25 (250s): first tile of atlas 1
    expect(resolveAtlasTile(SAMPLE_ATLAS, 250)).toMatchObject({
      atlasIdx: 1,
      url: "https://s3/p/sprite_001.jpg?sig=1",
      col: 0,
      row: 0,
      offsetX: 0,
      offsetY: 0,
      tileIdx: 25,
    });

    // Tile 53 (525s rounds to 53 -> local idx 3 -> row 0, col 3 of atlas 2)
    expect(resolveAtlasTile(SAMPLE_ATLAS, 525)).toMatchObject({
      atlasIdx: 2,
      url: "https://s3/p/sprite_002.jpg?sig=2",
      col: 3,
      row: 0,
      offsetX: -960,
      offsetY: 0,
      tileIdx: 53,
    });

    // Tile 55 (550s -> local idx 5 -> row 1, col 0 of atlas 2)
    expect(resolveAtlasTile(SAMPLE_ATLAS, 550)).toMatchObject({
      atlasIdx: 2,
      col: 0,
      row: 1,
      offsetX: 0,
      offsetY: -180,
      tileIdx: 55,
    });

    // Last tile (tile 59): row 1, col 4 of atlas 2
    expect(resolveAtlasTile(SAMPLE_ATLAS, 590)).toMatchObject({
      atlasIdx: 2,
      col: 4,
      row: 1,
      offsetX: -1280,
      offsetY: -180,
      tileIdx: 59,
    });
  });

  it("clamps out-of-range timestamps and rejects malformed specs", () => {
    expect(resolveAtlasTile(SAMPLE_ATLAS, -100)?.tileIdx).toBe(0);
    expect(resolveAtlasTile(SAMPLE_ATLAS, 99999)?.tileIdx).toBe(59);
    expect(resolveAtlasTile(null, 10)).toBeNull();
    expect(resolveAtlasTile(undefined, 10)).toBeNull();
    expect(
      resolveAtlasTile({ ...SAMPLE_ATLAS, atlases: [] }, 10),
    ).toBeNull();
    expect(
      resolveAtlasTile({ ...SAMPLE_ATLAS, cols: 0 }, 10),
    ).toBeNull();
  });
});

describe("scrubPreview capture policy & extension integration", () => {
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

  it("disables local capture when server atlas is present and enables fallback when absent", () => {
    expect(shouldCaptureLocalPreview(true)).toBe(false);
    expect(shouldCaptureLocalPreview(false)).toBe(true);
    expect(resolveScrubPreviewMode(SAMPLE_ATLAS)).toBe("server");
    expect(resolveScrubPreviewMode(null)).toBe("local");
  });

  it("subscribes to ctx.frames cleanly (session suppresses capture when atlas active) and handles onScrubPreview", () => {
    const subscribed = vi.fn(() => () => {});
    const runtime = createExtensionRuntime(
      [scrubPreview],
      makeDeps({
        frames: { subscribe: subscribed },
      }),
    );
    expect(subscribed).toHaveBeenCalledTimes(1);
    runtime.notifyOpen({
      url: "https://api/media/1/hls/master.m3u8?st=abc",
      startAt: 0,
      source: "hls",
      contentKey: "ep:ep-1",
      legacyKeys: ["f-10"],
      scrubPreview: SAMPLE_ATLAS,
    });
    // Updating atlases after token refresh must not throw.
    expect(() => runtime.notifyScrubPreview(null)).not.toThrow();
    expect(() => runtime.notifyScrubPreview(SAMPLE_ATLAS)).not.toThrow();
    runtime.dispose();
  });
});
