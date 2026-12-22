/**
 * Stable per-file key for extension storage (scrub preview cache, bookmarks).
 * Prefers the `#/player/{fileId}` route id; falls back to the normalized
 * stream URL path (presigned query strings change per fetch — the path does
 * not). Rooms keep `#/room/{code}` so the URL fallback covers them.
 */

import {
  getCurrentHashRoute,
  matchPlayerRoute,
} from "../../../lib/routeResolver";
import type { ExtensionStorage } from "./types";

/** Normalize a media URL to a stable storage key part. */
export function mediaKeyFromUrl(url: string | null | undefined): string | null {
  if (!url) return null;
  const raw = String(url).trim();
  if (!raw) return null;
  try {
    const parsed = new URL(raw, "http://local.invalid");
    const path = parsed.pathname.replace(/\/+$/, "");
    return path ? path : null;
  } catch {
    return raw;
  }
}

/** Best stable key for the currently playing file (never throws). */
export function currentMediaKey(openUrl?: string | null): string {
  try {
    const fromRoute = matchPlayerRoute(getCurrentHashRoute());
    if (fromRoute) return fromRoute;
  } catch {
    // No window / bad hash — fall through to the URL key.
  }
  return mediaKeyFromUrl(openUrl) ?? "unknown";
}

/**
 * Read-through migration helper for extension storage: checks `canonicalKey`
 * first; if absent or empty, inspects `legacyKeys` in order and lazily copies
 * the first matching entry into `canonicalKey` so user data is never lost.
 */
export function readThroughStorage<T>(
  storage: ExtensionStorage,
  canonicalKey: string,
  legacyKeys: readonly string[] | undefined,
  isNonEmpty: (value: T) => boolean,
): T | null {
  const current = storage.get<T | null>(canonicalKey, null);
  if (current !== null && isNonEmpty(current)) {
    return current;
  }
  for (const legacy of legacyKeys ?? []) {
    if (!legacy || legacy === canonicalKey) continue;
    const migrated = storage.get<T | null>(legacy, null);
    if (migrated !== null && isNonEmpty(migrated)) {
      try {
        storage.set(canonicalKey, migrated);
      } catch {
        // ignore quota
      }
      return migrated;
    }
  }
  return null;
}
