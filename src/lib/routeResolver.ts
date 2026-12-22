import type { DeepLinkPayload } from "./deepLink";
import { parseDeepLink } from "./deepLink";

/** Hash route paths used by the shell. */
export const ROUTES = {
  home: "#/",
  login: "#/login",
  catalog: "#/catalog",
  library: "#/library",
  tasks: "#/tasks",
  history: "#/history",
  settings: "#/settings",
  account: "#/account",
  admin: "#/admin",
  media: (id: string | number) => `#/media/${id}`,
  player: (fileId: string | number) => `#/player/${fileId}`,
  playerEpisode: (episodeId: string | number) =>
    `#/player/episode/${encodeURIComponent(String(episodeId))}`,
  playerSource: (sourceId: string | number) =>
    `#/player/source/${encodeURIComponent(String(sourceId))}`,
  room: (code: string) => `#/room/${code}`,
} as const;

/**
 * Legacy hashes land in the new three-destination IA:
 * tasks/history → library hub, account → settings (account block).
 */
export function resolveLegacyRoute(hash: string): string | null {
  if (hash === ROUTES.tasks || hash === ROUTES.history) return ROUTES.library;
  if (hash === ROUTES.account) return ROUTES.settings;
  return null;
}

/**
 * Map a parsed deep-link payload to a hash route path.
 * Auth callback lands on home; the tokens themselves are handled separately
 * (emitted in memory only) and must not be persisted by routing code.
 */
export function resolveRoute(payload: DeepLinkPayload): string {
  switch (payload.kind) {
    case "home":
    case "authCallback":
      return ROUTES.home;
    case "room":
      return ROUTES.room(payload.roomCode);
  }
}

/** Parse a raw `seans://` URL and resolve the target hash route, or null if ignored. */
export function resolveRouteFromDeepLink(raw: string): string | null {
  const payload = parseDeepLink(raw);
  return payload ? resolveRoute(payload) : null;
}

/** Read the current hash route (e.g. `#/room/ABCD2345`). Always starts with `#/`. */
export function getCurrentHashRoute(): string {
  const hash = window.location.hash;
  return hash.length > 0 ? hash : ROUTES.home;
}

/** Extract the room code from a `#/room/{code}` hash route, if any. */
export function matchRoomRoute(hash: string): string | null {
  const m = /^#\/room\/([A-Z2-9]{8})$/.exec(hash);
  return m ? m[1] : null;
}

const PENDING_ROUTE_KEY = "seans.pendingRoute";

/**
 * Remember the route an anonymous user was heading to (e.g. a shared room
 * link) so login can return them there instead of home.
 */
export function stashPendingRoute(route: string): void {
  if (route === ROUTES.login || route === ROUTES.home) return;
  try {
    sessionStorage.setItem(PENDING_ROUTE_KEY, route);
  } catch {
    // storage may be unavailable — login falls back to home
  }
}

/** Consume the stashed pre-login destination (one-shot). */
export function takePendingRoute(): string | null {
  try {
    const value = sessionStorage.getItem(PENDING_ROUTE_KEY);
    if (value) sessionStorage.removeItem(PENDING_ROUTE_KEY);
    return value;
  } catch {
    return null;
  }
}

/** Extract the media id from a `#/media/{id}` hash route, if any. */
export function matchMediaRoute(hash: string): string | null {
  const m = /^#\/media\/([^/]+)$/.exec(hash);
  return m ? m[1] : null;
}

export type PlayerRouteMatch = {
  kind: "episode" | "source" | "legacy";
  id: string;
};

function safeDecode(part: string): string {
  try {
    return decodeURIComponent(part);
  } catch {
    return part;
  }
}

/** Parse `#/player/episode/:id`, `#/player/source/:id`, or legacy `#/player/:id`. */
export function parsePlayerRoute(hash: string): PlayerRouteMatch | null {
  const ep = /^#\/player\/episode\/([^/]+)$/.exec(hash);
  if (ep) return { kind: "episode", id: safeDecode(ep[1]) };
  const src = /^#\/player\/source\/([^/]+)$/.exec(hash);
  if (src) return { kind: "source", id: safeDecode(src[1]) };
  const legacy = /^#\/player\/([^/]+)$/.exec(hash);
  if (legacy) return { kind: "legacy", id: safeDecode(legacy[1]) };
  return null;
}

/** Extract the id from a `#/player/...` hash route, if any. */
export function matchPlayerRoute(hash: string): string | null {
  return parsePlayerRoute(hash)?.id ?? null;
}

/**
 * Full-bleed routes render without the left nav (player, room).
 * Login is the auth gate and is handled separately by the router.
 */
export function isFullBleedRoute(hash: string): boolean {
  return matchPlayerRoute(hash) !== null || matchRoomRoute(hash) !== null;
}

/** True when the user is permitted to view the given route (`#/admin` requires `is_admin`). */
export function canAccessAdminRoute(
  route: string,
  isAdmin: boolean | undefined,
): boolean {
  return route !== ROUTES.admin || isAdmin === true;
}
