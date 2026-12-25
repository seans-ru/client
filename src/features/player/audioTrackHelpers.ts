/**
 * Playback audio-track labels and per-item selection preference.
 * Pure — no React/DOM/Tauri. Labels follow the product voiceover vocabulary:
 *   ["dub"]            → «Русский дубляж»
 *   ["voice"]          → «Многоголосый»
 *   ["studio_dub"]     → studio title / «Студийный дубляж»
 *   ["one_voice"]      → «Одноголосый»
 *   ["original"]       → «Оригинал»
 *   ["dual_audio"]     → «Dual/Multi»
 */

import type {
  PlaybackAudioTrack,
  PlaybackHlsVariant,
  PlaybackSubtitleTrack,
} from "../../api/playback";
import type { PlayerTrack } from "./playerTypes";

/** localStorage keys use this prefix (non-sensitive UI preference). */
export const AUDIO_PREF_PREFIX = "seans.audio";
/** localStorage key for the user's preferred HLS quality (`"no"` = ABR or bps). */
export const HLS_QUALITY_STORAGE_KEY = "seans.player.hlsQuality";

export type AudioPrefScope =
  | { kind: "movie"; mediaId: string }
  /** Default product choice for series: per-episode (`seans.audio.ep.*` when `episodeId` is set). */
  | {
      kind: "episode";
      mediaId: string;
      fileId?: string;
      episodeId?: string;
      season?: number | null;
      episode?: number | null;
    }
  /** Opt-in whole-season preference. */
  | { kind: "season"; mediaId: string; season: number };

/** Storage key for an audio preference scope. */
export function audioPrefKey(scope: AudioPrefScope): string {
  switch (scope.kind) {
    case "movie":
      return `${AUDIO_PREF_PREFIX}.media.${scope.mediaId}`;
    case "season":
      return `${AUDIO_PREF_PREFIX}.season.${scope.mediaId}:${scope.season}`;
    case "episode": {
      if (scope.episodeId) {
        return `${AUDIO_PREF_PREFIX}.ep.${scope.mediaId}.${scope.episodeId}`;
      }
      return `${AUDIO_PREF_PREFIX}.episode.${scope.mediaId}.${scope.fileId ?? "unknown"}`;
    }
  }
}

/** Russian display label for a language tag. */
export function formatAudioLanguage(language: string | null | undefined): string {
  const lang = String(language ?? "").trim().toLowerCase();
  switch (lang) {
    case "ru":
    case "rus":
      return "рус";
    case "en":
    case "eng":
      return "англ";
    case "uk":
    case "ukr":
      return "укр";
    case "be":
      return "бел";
    case "de":
      return "нем";
    case "fr":
      return "фр";
    case "es":
      return "исп";
    case "it":
      return "ит";
    case "ja":
      return "яп";
    case "ko":
      return "кор";
    case "zh":
      return "кит";
    case "":
      return "";
    default:
      return lang;
  }
}

/**
 * Product label for a playback audio track (flags first, then title/lang).
 * Flag priority: original > dub > studio_dub > voice > one_voice > dual_audio.
 */
export function formatPlaybackAudioLabel(track: PlaybackAudioTrack): string {
  // Backend-composed label wins when present (seans `audio_tracks[].label`).
  const backendLabel = String(track.label ?? "").trim();
  if (backendLabel) return backendLabel;

  const flags = (track.flags ?? []).map((f) => String(f).toLowerCase());
  const title = String(track.title ?? "").trim();
  const lang = formatAudioLanguage(track.language);
  const has = (f: string) => flags.includes(f);

  if (has("original")) {
    return lang ? `Оригинал · ${lang}` : "Оригинал";
  }
  if (has("dub")) {
    // Product copy names the Russian dub explicitly; other languages keep the tag.
    if (!lang || lang === "рус") return "Русский дубляж";
    return `Дубляж · ${lang}`;
  }
  if (has("studio_dub")) {
    return title || "Студийный дубляж";
  }
  if (has("voice")) {
    return title ? `Многоголосый · ${title}` : "Многоголосый";
  }
  if (has("one_voice")) {
    return title ? `Одноголосый · ${title}` : "Одноголосый";
  }
  if (has("dual_audio")) {
    return title ? `Dual/Multi · ${title}` : "Dual/Multi";
  }
  if (title) return title;
  if (lang) return lang;
  return `Аудио ${String(track.id)}`;
}

/** True when the track is an external file (ac3/m4a) rather than in-container. */
export function isExternalAudioTrack(track: PlaybackAudioTrack): boolean {
  return track.embedded === false;
}

/**
 * Resolve the track to select on open.
 * Order (issue #9): explicit id (if still present) → user rule kind →
 * saved preference → original → first.
 */
export function resolvePreferredAudioTrack(
  tracks: readonly PlaybackAudioTrack[],
  options: {
    preferredId?: string | number | null;
    savedId?: string | number | null;
    rule?: AudioRuleKind | null;
  } = {},
): PlaybackAudioTrack | null {
  if (tracks.length === 0) return null;
  const find = (id: string | number | null | undefined) =>
    id == null ? null : tracks.find((t) => String(t.id) === String(id)) ?? null;

  const ruleKind = parseAudioRuleKind(options.rule);
  const ruleTrack =
    ruleKind == null
      ? null
      : (tracks.find((t) => classifyAudioKind(t) === ruleKind) ?? null);

  return (
    find(options.preferredId) ??
    ruleTrack ??
    find(options.savedId) ??
    tracks.find((t) => (t.flags ?? []).map(String).includes("original")) ??
    tracks[0]
  );
}

/** Map playback flag kinds into a compact badge tone for UI chips. */
export type AudioBadgeTone = "accent" | "neutral" | "warning" | "info";

export function audioBadgeTone(track: PlaybackAudioTrack): AudioBadgeTone {
  const flags = (track.flags ?? []).map((f) => String(f).toLowerCase());
  if (flags.includes("original")) return "accent";
  if (flags.includes("dub")) return "info";
  if (flags.includes("dual_audio")) return "warning";
  return "neutral";
}

/**
 * Persisted selection helpers — localStorage with safe no-ops outside DOM.
 * Values are track ids (stringified API ids).
 */
export function loadAudioPreference(key: string): string | null {
  if (typeof localStorage === "undefined") return null;
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

/**
 * Read-through preference migration: checks `canonicalKey` first; if absent,
 * falls back to the first matching `legacyKey` and lazily copies its value to
 * `canonicalKey` so existing user preferences are never lost.
 */
export function migrateAudioPreference(
  canonicalKey: string,
  legacyKeys: readonly string[],
): string | null {
  const current = loadAudioPreference(canonicalKey);
  if (current != null) return current;
  for (const legacy of legacyKeys) {
    if (!legacy || legacy === canonicalKey) continue;
    const val = loadAudioPreference(legacy);
    if (val != null) {
      saveAudioPreference(canonicalKey, val);
      return val;
    }
  }
  return null;
}

export function saveAudioPreference(key: string, trackId: string | number): void {
  if (typeof localStorage === "undefined") return;
  try {
    localStorage.setItem(key, String(trackId));
  } catch {
    // quota / private mode — preference is best-effort
  }
}

/** Default HLS quality preference: start at best available rung instead of FFmpeg's 240p-first `"no"`. */
export const DEFAULT_HLS_QUALITY = "max";

/** Sort HLS video variants from highest quality (height, then bandwidth) to lowest. */
export function sortHlsVariantsDesc(
  variants?: readonly PlaybackHlsVariant[] | null,
): PlaybackHlsVariant[] {
  if (!variants || variants.length === 0) return [];
  return [...variants].sort(
    (a, b) =>
      (b.height ?? 0) - (a.height ?? 0) ||
      (b.bandwidth ?? 0) - (a.bandwidth ?? 0) ||
      String(b.id ?? "").localeCompare(String(a.id ?? "")),
  );
}

/** Find an HLS variant by its id, label (case-insensitive), or numeric bandwidth. */
export function findHlsVariantByKey(
  key: string | null | undefined,
  variants?: readonly PlaybackHlsVariant[] | null,
): PlaybackHlsVariant | null {
  const trimmed = String(key ?? "").trim();
  if (!trimmed || !variants || variants.length === 0) return null;
  const lower = trimmed.toLowerCase();
  const byName = variants.find(
    (v) =>
      String(v.id ?? "").trim().toLowerCase() === lower ||
      String(v.label ?? "").trim().toLowerCase() === lower,
  );
  if (byName) return byName;
  if (/^[1-9]\d*$/.test(trimmed)) {
    const bps = Number.parseInt(trimmed, 10);
    const byBps = variants.find((v) => v.bandwidth === bps);
    if (byBps) return byBps;
  }
  return null;
}

/** Parse target vertical resolution from a quality name like `"1080p"` / `"720p"`. */
function parseHeightFromQualityName(name: string): number | null {
  const m = /^(\d{3,4})p$/i.exec(name.trim());
  if (!m) return null;
  const h = Number.parseInt(m[1], 10);
  return Number.isFinite(h) && h > 0 ? h : null;
}

/**
 * Resolve a stored HLS quality preference (`"max"`, `"min"`, `"no"`, `"1080p"`, `"720p"`, or bps)
 * into the exact `hls-bitrate` value expected by `libmpv` for the current asset's `variants`.
 */
export function resolveHlsBitrateForVariants(
  preference: string | null | undefined,
  variants?: readonly PlaybackHlsVariant[] | null,
): string {
  const trimmed = String(preference ?? "").trim();
  const lower = trimmed.toLowerCase();
  if (!trimmed || lower === "max" || lower === "no") {
    return DEFAULT_HLS_QUALITY;
  }
  if (lower === "min") return "min";

  const sorted = sortHlsVariantsDesc(variants);
  const matched = findHlsVariantByKey(trimmed, sorted);
  if (matched) {
    return matched.bandwidth > 0 ? String(matched.bandwidth) : DEFAULT_HLS_QUALITY;
  }

  // Legacy numeric bps stored from a different release: fall back safely instead of picking wrong rung.
  if (/^[1-9]\d*$/.test(trimmed)) {
    return sorted.length > 0 ? DEFAULT_HLS_QUALITY : trimmed;
  }

  // Named rung (e.g. "1080p" or "720p") not present verbatim in this asset's variants:
  // pick the highest rung whose height <= target, or the highest available rung overall.
  const targetHeight = parseHeightFromQualityName(trimmed);
  if (targetHeight != null && sorted.length > 0) {
    const atOrBelow = sorted.find((v) => v.height > 0 && v.height <= targetHeight + 16);
    const chosen = atOrBelow ?? sorted[0];
    if (chosen && chosen.bandwidth > 0) {
      return String(chosen.bandwidth);
    }
  }

  return DEFAULT_HLS_QUALITY;
}

/**
 * Load persisted HLS quality preference (`"max"` by default).
 * Migrates legacy `"no"` (which caused FFmpeg HLS to always start at 240p) to `"max"`.
 */
export function loadHlsQuality(): string {
  const raw = loadAudioPreference(HLS_QUALITY_STORAGE_KEY);
  if (!raw) return DEFAULT_HLS_QUALITY;
  const trimmed = raw.trim();
  const lower = trimmed.toLowerCase();
  if (!trimmed || lower === "no" || lower === "max") return DEFAULT_HLS_QUALITY;
  if (lower === "min") return "min";
  if (/^[1-9]\d*$/.test(trimmed)) return trimmed;
  if (/^\d{3,4}p$/i.test(trimmed)) return lower;
  return trimmed;
}

export function saveHlsQuality(bitrate: string): void {
  const trimmed = String(bitrate ?? "").trim();
  if (!trimmed) return;
  const lower = trimmed.toLowerCase();
  // Never persist `"no"` as the default quality — it forces FFmpeg HLS to start at 240p.
  const normalized = lower === "no" ? DEFAULT_HLS_QUALITY : trimmed;
  saveAudioPreference(HLS_QUALITY_STORAGE_KEY, normalized);
}

/** Normalize ISO-639-1 / ISO-639-2 language tags to a canonical 2-letter code. */
export function normalizeIso639Lang(lang: string | null | undefined): string {
  const raw = String(lang ?? "").trim().toLowerCase().split(/[-_]/)[0] ?? "";
  switch (raw) {
    case "rus":
    case "ru":
      return "ru";
    case "eng":
    case "en":
      return "en";
    case "jpn":
    case "ja":
      return "ja";
    case "ukr":
    case "uk":
      return "uk";
    case "bel":
    case "be":
      return "be";
    case "deu":
    case "ger":
    case "de":
      return "de";
    case "fra":
    case "fre":
    case "fr":
      return "fr";
    case "spa":
    case "es":
      return "es";
    case "ita":
    case "it":
      return "it";
    case "kor":
    case "ko":
      return "ko";
    case "zho":
    case "chi":
    case "zh":
      return "zh";
    case "pol":
    case "pl":
      return "pl";
    case "por":
    case "pt":
      return "pt";
    case "":
      return "";
    default:
      return raw;
  }
}

function normLabel(value: string | null | undefined): string {
  return String(value ?? "").trim().toLowerCase();
}

/**
 * Resolve a backend `PlaybackAudioTrack` to the real mpv audio track id after
 * `file_loaded`. NEVER returns `0` (which in mpv means `aid=no` / mute):
 * returns `null` when no safe match exists.
 */
export function resolveMpvAudioTrackId(
  target: PlaybackAudioTrack,
  allApiTracks: readonly PlaybackAudioTrack[],
  mpvTracks: readonly PlayerTrack[],
): number | null {
  const mpvAudio = mpvTracks.filter((t) => t.kind === "audio" && t.id > 0);
  if (mpvAudio.length === 0) return null;

  // Step 1: explicit mpv_track_id / track_index if present in mpv.
  const explicit = target.mpv_track_id ?? target.track_index;
  if (typeof explicit === "number" && Number.isFinite(explicit) && explicit > 0) {
    const found = mpvAudio.find((t) => t.id === explicit);
    if (found) return found.id;
  }

  const wantExternal = isExternalAudioTrack(target);

  // Step 2: exact normalized title / label / hls slug match (preferring matching external flag).
  const candidateTitles = [
    normLabel(target.title),
    normLabel(target.label),
    normLabel(target.hls_track_id),
  ].filter((v) => v.length > 0);
  if (candidateTitles.length > 0) {
    const exact =
      mpvAudio.find(
        (t) => t.external === wantExternal && candidateTitles.includes(normLabel(t.title)),
      ) ?? mpvAudio.find((t) => candidateTitles.includes(normLabel(t.title)));
    if (exact) return exact.id;
  }

  // Step 3: normalized ISO-639 language + classified voiceover kind + external flag.
  const wantLang = normalizeIso639Lang(target.language);
  const wantKind = classifyAudioKind(target);
  const langMatches = wantLang
    ? mpvAudio.filter((t) => normalizeIso639Lang(t.lang) === wantLang)
    : mpvAudio;
  const poolByExternal = langMatches.filter((t) => t.external === wantExternal);
  const scoped = poolByExternal.length > 0 ? poolByExternal : langMatches;

  if (wantKind !== "other" && scoped.length > 0) {
    const byKind = scoped.find((t) => classifyAudioKind(t) === wantKind);
    if (byKind) return byKind.id;
  }

  // Step 4: positional index among external vs embedded tracks (only when
  // language is unknown or matches — never silently pick a conflicting language).
  const sameKindApi = allApiTracks.filter((t) => isExternalAudioTrack(t) === wantExternal);
  const pos = sameKindApi.findIndex((t) => String(t.id) === String(target.id));
  if (pos >= 0) {
    const sameKindMpv = mpvAudio.filter((t) => t.external === wantExternal);
    const candidate = sameKindMpv[pos];
    if (candidate) {
      const candLang = normalizeIso639Lang(candidate.lang);
      if (!wantLang || !candLang || candLang === wantLang) {
        return candidate.id;
      }
    }
  }

  // Fallback: if language matched uniquely, return that track.
  if (wantLang && langMatches.length === 1) {
    return langMatches[0].id;
  }

  // Step 5: if there is only a single audio track with no conflicting language,
  // selecting it is safe; else return null so callers NEVER write `aid=0` (mute).
  if (mpvAudio.length === 1) {
    const onlyLang = normalizeIso639Lang(mpvAudio[0].lang);
    if (!wantLang || !onlyLang || onlyLang === wantLang) {
      return mpvAudio[0].id;
    }
  }
  return null;
}

/**
 * Resolve a backend `PlaybackSubtitleTrack` to the real mpv subtitle track id
 * after `file_loaded`. NEVER returns `0` (which turns subtitles off).
 */
export function resolveMpvSubtitleTrackId(
  target: PlaybackSubtitleTrack,
  allApiTracks: readonly PlaybackSubtitleTrack[],
  mpvTracks: readonly PlayerTrack[],
): number | null {
  const mpvSubs = mpvTracks.filter((t) => t.kind === "sub" && t.id > 0);
  if (mpvSubs.length === 0) return null;

  // Step 1: explicit mpv_track_id / track_index.
  const explicit = target.mpv_track_id ?? target.track_index;
  if (typeof explicit === "number" && Number.isFinite(explicit) && explicit > 0) {
    const found = mpvSubs.find((t) => t.id === explicit);
    if (found) return found.id;
  }

  const wantExternal = target.embedded === false;

  // Step 2: exact normalized title / label match.
  const candidateTitles = [normLabel(target.title), normLabel(target.label)].filter(
    (v) => v.length > 0,
  );
  if (candidateTitles.length > 0) {
    const exact =
      mpvSubs.find(
        (t) => t.external === wantExternal && candidateTitles.includes(normLabel(t.title)),
      ) ?? mpvSubs.find((t) => candidateTitles.includes(normLabel(t.title)));
    if (exact) return exact.id;
  }

  // Step 3: normalized ISO-639 language + external flag.
  const wantLang = normalizeIso639Lang(target.language);
  if (wantLang) {
    const byLangExt = mpvSubs.filter(
      (t) => t.external === wantExternal && normalizeIso639Lang(t.lang) === wantLang,
    );
    if (byLangExt.length === 1) return byLangExt[0].id;
    if (byLangExt.length > 1) {
      const apiLangMatches = allApiTracks.filter(
        (s) =>
          (s.embedded === false) === wantExternal &&
          normalizeIso639Lang(s.language) === wantLang,
      );
      const idx = apiLangMatches.findIndex((s) => String(s.id) === String(target.id));
      if (idx >= 0 && byLangExt[idx]) return byLangExt[idx].id;
      return byLangExt[0].id;
    }
  }

  // Step 4: positional index among external vs embedded subtitles (only when
  // language is unknown or matches).
  const sameKindApi = allApiTracks.filter((s) => (s.embedded === false) === wantExternal);
  const pos = sameKindApi.findIndex((s) => String(s.id) === String(target.id));
  if (pos >= 0) {
    const sameKindMpv = mpvSubs.filter((t) => t.external === wantExternal);
    const candidate = sameKindMpv[pos];
    if (candidate) {
      const candLang = normalizeIso639Lang(candidate.lang);
      if (!wantLang || !candLang || candLang === wantLang) {
        return candidate.id;
      }
    }
  }

  return null;
}

const SUB_FORMAT_PRIORITY: Record<string, number> = {
  ass: 4,
  ssa: 3,
  srt: 2,
  vtt: 1,
};

function subtitleFormatOf(track: PlaybackSubtitleTrack): string {
  const explicit = String(track.format ?? "").trim().toLowerCase();
  if (explicit) return explicit;
  const rawUrl = String(track.url ?? "").split("?")[0]?.toLowerCase() ?? "";
  if (rawUrl.endsWith(".ass")) return "ass";
  if (rawUrl.endsWith(".ssa")) return "ssa";
  if (rawUrl.endsWith(".srt")) return "srt";
  if (rawUrl.endsWith(".vtt")) return "vtt";
  return "";
}

/**
 * Extract external subtitle URLs for `sub-files`, deduplicating duplicate
 * format variants (preferring `.ass` > `.ssa` > `.srt` > `.vtt` for `libass`
 * styling fidelity).
 */
export function selectExternalSubUrls(
  tracks: readonly PlaybackSubtitleTrack[],
): string[] {
  const bestByGroup = new Map<
    string,
    { url: string; priority: number; order: number }
  >();
  let order = 0;
  for (const track of tracks) {
    if (track.embedded !== false) continue;
    const url = String(track.url ?? "").trim();
    if (!url) continue;
    const groupKey = `${normalizeIso639Lang(track.language)}::${normLabel(track.title ?? track.label) || String(track.id)}`;
    const fmt = subtitleFormatOf(track);
    const priority = SUB_FORMAT_PRIORITY[fmt] ?? 0;
    const existing = bestByGroup.get(groupKey);
    if (!existing) {
      bestByGroup.set(groupKey, { url, priority, order: order++ });
    } else if (priority > existing.priority) {
      bestByGroup.set(groupKey, { url, priority, order: existing.order });
    }
  }
  return [...bestByGroup.values()]
    .sort((a, b) => a.order - b.order)
    .map((entry) => entry.url);
}

export function clearAudioPreference(key: string): void {
  if (typeof localStorage === "undefined") return;
  try {
    localStorage.removeItem(key);
  } catch {
    // ignore
  }
}

/* ------------------------------------------------------------------ issue #9
 * Audio track rules with smart memory (issue #9).
 *
 * Priority at open (issue ТЗ): explicit in-session pick → user rule →
 * remembered per-media/episode pick → default (original / first).
 * The rule and the pick history live in localStorage under the
 * `seans.audio.*` convention so the player logic (usePlayback) and the
 * `extensions/audioRules` UI share one store.
 */

/** Rule kinds offered in the settings menu (issue #9 vocabulary). */
export type AudioRuleKind = "original" | "dub" | "voice" | "one_voice";

/** Classification of a track: the four rule kinds plus "other". */
export type AudioKind = AudioRuleKind | "other";

export const AUDIO_RULE_KINDS: readonly AudioRuleKind[] = [
  "original",
  "dub",
  "voice",
  "one_voice",
];

export const AUDIO_RULE_KEY = `${AUDIO_PREF_PREFIX}.rule`;
export const AUDIO_RULE_ASK_KEY = `${AUDIO_PREF_PREFIX}.rule.ask`;
export const AUDIO_PICKS_KEY = `${AUDIO_PREF_PREFIX}.picks`;
export const AUDIO_PROPOSAL_KEY = `${AUDIO_PREF_PREFIX}.proposal`;
export const AUDIO_PROPOSAL_DISMISS_KEY = `${AUDIO_PREF_PREFIX}.proposal.dismissed`;
export const AUDIO_ASKED_PREFIX = `${AUDIO_PREF_PREFIX}.asked.`;

/** Cap on the remembered pick history (oldest entries are dropped). */
export const AUDIO_PICKS_MAX = 50;
/** How many same-kind picks in one media trigger the "make permanent" offer. */
export const AUDIO_RULE_MIN_REPEATS = 2;

export function parseAudioRuleKind(raw: unknown): AudioRuleKind | null {
  return (AUDIO_RULE_KINDS as readonly unknown[]).includes(raw)
    ? (raw as AudioRuleKind)
    : null;
}

/**
 * Classify a track by its voiceover flags (the issue's classification
 * source). Accepts both `PlaybackAudioTrack` (flags present) and an mpv
 * track (no flags — title/label keyword fallback).
 */
export function classifyAudioKind(track: {
  flags?: readonly (string | number)[] | null;
  title?: string | null;
  label?: string | null;
}): AudioKind {
  const flags = (track.flags ?? []).map((f) => String(f).toLowerCase());
  const has = (flag: string) => flags.includes(flag);
  if (has("original")) return "original";
  if (has("dub") || has("studio_dub")) return "dub";
  if (has("voice")) return "voice";
  if (has("one_voice")) return "one_voice";

  // Fallback for flagless (mpv) tracks: match the product labels.
  // `one_voice` is checked before `voice` (the token is a substring).
  const text = `${String(track.label ?? "")} ${String(track.title ?? "")}`.toLowerCase();
  if (text.includes("original") || text.includes("оригинал")) return "original";
  if (text.includes("one_voice") || text.includes("одноголос")) return "one_voice";
  if (text.includes("dub") || text.includes("дубляж")) return "dub";
  if (text.includes("voice") || text.includes("многоголос")) return "voice";
  return "other";
}

export function loadAudioRuleKind(): AudioRuleKind | null {
  return parseAudioRuleKind(loadAudioPreference(AUDIO_RULE_KEY));
}

export function saveAudioRuleKind(kind: AudioRuleKind | null): void {
  if (kind == null) clearAudioPreference(AUDIO_RULE_KEY);
  else saveAudioPreference(AUDIO_RULE_KEY, kind);
}

export function loadAudioAskFirstOpen(): boolean {
  return loadAudioPreference(AUDIO_RULE_ASK_KEY) === "1";
}

export function saveAudioAskFirstOpen(value: boolean): void {
  if (value) saveAudioPreference(AUDIO_RULE_ASK_KEY, "1");
  else clearAudioPreference(AUDIO_RULE_ASK_KEY);
}

/** One remembered explicit pick (issue #9 smart memory). */
export type AudioPickRecord = {
  /** Series/movie media id — picks are grouped per media («в сериале»). */
  mediaKey: string;
  kind: AudioKind;
  at: number;
};

/** Pending «сделать постоянным» offer. */
export type AudioRuleProposal = {
  kind: AudioRuleKind;
  mediaKey: string;
};

export function proposalKey(proposal: AudioRuleProposal): string {
  return `${proposal.mediaKey}:${proposal.kind}`;
}

export function parseAudioPicks(raw: unknown): AudioPickRecord[] {
  if (!Array.isArray(raw)) return [];
  const out: AudioPickRecord[] = [];
  for (const entry of raw) {
    const record = (entry ?? {}) as Partial<AudioPickRecord>;
    const kind = record.kind;
    const valid =
      kind === "other" || (AUDIO_RULE_KINDS as readonly unknown[]).includes(kind);
    if (!valid) continue;
    if (typeof record.mediaKey !== "string" || !record.mediaKey) continue;
    out.push({
      mediaKey: record.mediaKey,
      kind: kind as AudioKind,
      at: typeof record.at === "number" ? record.at : 0,
    });
  }
  return out;
}

export function parseAudioRuleProposal(raw: unknown): AudioRuleProposal | null {
  const record = (raw ?? {}) as Partial<AudioRuleProposal>;
  const kind = parseAudioRuleKind(record.kind);
  if (!kind) return null;
  if (typeof record.mediaKey !== "string" || !record.mediaKey) return null;
  return { kind, mediaKey: record.mediaKey };
}

function loadJsonPreference(key: string): unknown {
  const raw = loadAudioPreference(key);
  if (raw == null) return null;
  try {
    return JSON.parse(raw);
  } catch {
    return null;
  }
}

function saveJsonPreference(key: string, value: unknown): void {
  if (value == null) clearAudioPreference(key);
  else saveAudioPreference(key, JSON.stringify(value));
}

export function loadAudioPicks(): AudioPickRecord[] {
  return parseAudioPicks(loadJsonPreference(AUDIO_PICKS_KEY));
}

export function saveAudioPicks(picks: readonly AudioPickRecord[]): void {
  saveJsonPreference(AUDIO_PICKS_KEY, [...picks]);
}

export function loadAudioRuleProposal(): AudioRuleProposal | null {
  return parseAudioRuleProposal(loadJsonPreference(AUDIO_PROPOSAL_KEY));
}

export function saveAudioRuleProposal(
  proposal: AudioRuleProposal | null,
): void {
  saveJsonPreference(AUDIO_PROPOSAL_KEY, proposal);
}

export function loadAudioProposalDismissed(): AudioRuleProposal | null {
  return parseAudioRuleProposal(loadJsonPreference(AUDIO_PROPOSAL_DISMISS_KEY));
}

export function saveAudioProposalDismissed(
  proposal: AudioRuleProposal | null,
): void {
  saveJsonPreference(AUDIO_PROPOSAL_DISMISS_KEY, proposal);
}

export function isProposalDismissed(
  proposal: AudioRuleProposal | null,
  dismissed: AudioRuleProposal | null,
): boolean {
  if (!proposal || !dismissed) return false;
  return proposalKey(proposal) === proposalKey(dismissed);
}

/** Append a pick, keeping the newest `AUDIO_PICKS_MAX` records. */
export function recordAudioPick(
  picks: readonly AudioPickRecord[],
  pick: AudioPickRecord,
): AudioPickRecord[] {
  return [...picks, pick].slice(-AUDIO_PICKS_MAX);
}

/**
 * Kind that repeats `minRepeats`+ times for `mediaKey` (issue #9:
 * «если пользователь 2+ раза выбрал один тип дорожки в сериале»).
 * Returns the most recently picked qualifying kind, or null.
 */
export function repeatedPickKind(
  picks: readonly AudioPickRecord[],
  mediaKey: string,
  minRepeats: number = AUDIO_RULE_MIN_REPEATS,
): AudioRuleKind | null {
  const counts = new Map<AudioKind, number>();
  for (const pick of picks) {
    if (pick.mediaKey !== mediaKey) continue;
    counts.set(pick.kind, (counts.get(pick.kind) ?? 0) + 1);
  }
  let best: AudioRuleKind | null = null;
  let bestAt = -1;
  for (const pick of picks) {
    if (pick.mediaKey !== mediaKey) continue;
    if (pick.kind === "other") continue;
    const count = counts.get(pick.kind) ?? 0;
    if (count < minRepeats) continue;
    if (pick.at >= bestAt) {
      bestAt = pick.at;
      best = pick.kind as AudioRuleKind;
    }
  }
  return best;
}

/**
 * Rule to propose after a pick: null when nothing repeats, the kind is
 * already the active rule, or the same offer was already dismissed.
 */
export function proposedRuleFromPicks(
  picks: readonly AudioPickRecord[],
  options: {
    mediaKey: string;
    existingRule?: AudioRuleKind | null;
    dismissed?: AudioRuleProposal | null;
    minRepeats?: number;
  },
): AudioRuleProposal | null {
  const kind = repeatedPickKind(picks, options.mediaKey, options.minRepeats);
  if (!kind) return null;
  if (options.existingRule === kind) return null;
  const proposal: AudioRuleProposal = { kind, mediaKey: options.mediaKey };
  if (isProposalDismissed(proposal, options.dismissed ?? null)) return null;
  return proposal;
}

/**
 * Record an explicit pick (called from `usePlayback.selectAudio`) and raise
 * the one-shot «сделать постоянным» proposal when the threshold is met.
 */
export function noteAudioPick(mediaKey: string, kind: AudioKind): void {
  if (!mediaKey) return;
  const next = recordAudioPick(loadAudioPicks(), {
    mediaKey,
    kind,
    at: Date.now(),
  });
  saveAudioPicks(next);
  const proposal = proposedRuleFromPicks(next, {
    mediaKey,
    existingRule: loadAudioRuleKind(),
    dismissed: loadAudioProposalDismissed(),
  });
  if (proposal) saveAudioRuleProposal(proposal);
}

/** Per-media «спрашивать при первом открытии» markers (issue #9). */
export function loadAudioAsked(mediaKey: string): boolean {
  return loadAudioPreference(`${AUDIO_ASKED_PREFIX}${mediaKey}`) === "1";
}

export function saveAudioAsked(mediaKey: string): void {
  saveAudioPreference(`${AUDIO_ASKED_PREFIX}${mediaKey}`, "1");
}
