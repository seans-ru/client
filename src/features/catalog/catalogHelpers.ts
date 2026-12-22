/**
 * Pure Common Catalog helpers (issue #89). No React/DOM/Tauri — unit-testable.
 */

import type { CatalogItem } from "../../api/types";
import { ROUTES } from "../../lib/routeResolver";
import type { OpenPlayerTargetInput } from "../player/playerNav";

export type CatalogBadge = {
  label: string;
  tone: "accent" | "neutral";
};

export const KP_TYPE_FILTERS: readonly { value: string; label: string }[] = [
  { value: "all", label: "Все" },
  { value: "film", label: "Фильмы" },
  { value: "series", label: "Сериалы" },
  { value: "anime", label: "Аниме" },
];

/** Russian label for Kinopoisk `kp_type` codes (supports both client & backend codes). */
export function formatKpType(kpType: string | null | undefined): string {
  switch (String(kpType ?? "").trim().toLowerCase()) {
    case "film":
    case "movie":
      return "Фильм";
    case "series":
    case "tv":
      return "Сериал";
    case "anime":
      return "Аниме";
    case "cartoon":
    case "animated":
      return "Мультфильм";
    case "":
      return "";
    default:
      return String(kpType);
  }
}

/** Normalize backend/client `kp_type` aliases so `film`↔`movie` and `series`↔`tv` match cleanly. */
export function normalizeKpTypeKey(kpType: string | null | undefined): string {
  const lower = String(kpType ?? "").trim().toLowerCase();
  if (lower === "film") return "movie";
  if (lower === "series") return "tv";
  return lower;
}

/** Quality / preview / episode badges for a Common Catalog card. */
export function catalogItemBadges(item: CatalogItem): CatalogBadge[] {
  const badges: CatalogBadge[] = [];
  const quality = String(item.max_quality ?? "").trim();
  if (quality) {
    badges.push({ label: quality, tone: "accent" });
  } else if (item.hls_ready) {
    badges.push({ label: "HLS", tone: "accent" });
  }
  if (item.has_preview) {
    badges.push({ label: "Превью", tone: "accent" });
  }
  if (item.available_episode_count > 1) {
    badges.push({
      label: `${item.available_episode_count} сер.`,
      tone: "neutral",
    });
  }
  const kindLabel = formatKpType(item.kp_type);
  if (kindLabel) {
    badges.push({ label: kindLabel, tone: "neutral" });
  }
  return badges;
}

/**
 * Resolve the primary watch action for a Common Catalog item:
 * - Single-episode / movie HLS title → direct player target (`episodeId` / `sourceId`).
 * - Multi-episode series → open media detail page (`#/media/{id}`) so the user picks an episode.
 * - Legacy non-HLS title → open media detail page to inspect releases/files.
 */
export function catalogItemPlayAction(item: CatalogItem): {
  kind: "play" | "details";
  href: string;
  target: OpenPlayerTargetInput | null;
} {
  const kpKey = normalizeKpTypeKey(item.kp_type);
  const isMultiEpisodeSeries =
    (kpKey === "tv") && item.available_episode_count > 1;

  if (item.hls_ready && !isMultiEpisodeSeries) {
    if (item.first_episode_id) {
      return {
        kind: "play",
        href: ROUTES.playerEpisode(item.first_episode_id),
        target: {
          mediaId: item.id,
          episodeId: item.first_episode_id,
          sourceId: item.source_id ?? null,
          legacyFileId: null,
          season: null,
          episode: null,
        },
      };
    }
    const effectiveSourceId = item.source_id ?? String(item.id);
    return {
      kind: "play",
      href: ROUTES.playerSource(effectiveSourceId),
      target: {
        mediaId: item.id,
        sourceId: effectiveSourceId,
        legacyFileId: null,
      },
    };
  }

  return {
    kind: "details",
    href: ROUTES.media(item.id),
    target: null,
  };
}

/** Client-side filter by search string and `kp_type`. */
export function filterCatalogItems(
  items: readonly CatalogItem[],
  options: { query?: string; kpType?: string } = {},
): CatalogItem[] {
  const q = String(options.query ?? "").trim().toLowerCase();
  const kpType = normalizeKpTypeKey(options.kpType ?? "all");
  return items.filter((item) => {
    if (kpType && kpType !== "all") {
      if (normalizeKpTypeKey(item.kp_type) !== kpType) {
        return false;
      }
    }
    if (!q) return true;
    const title = item.title.toLowerCase();
    const orig = String(item.original_title ?? "").toLowerCase();
    return title.includes(q) || orig.includes(q);
  });
}
