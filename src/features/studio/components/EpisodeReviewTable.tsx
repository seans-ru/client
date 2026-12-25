import { useState } from "react";
import { Badge, Button } from "../../../design/primitives";
import { formatBytes } from "../../../lib/format";
import { formatDuration } from "../studioHelpers";
import type { EditableAudioTrack, EditableSubtitleTrack } from "../types";
import type { StudioStore } from "../useStudioStore";

function formatEpisodeCode(season: number, episode: number, end: number | null): string {
  if (season === 0 && episode === 0) return "Фильм";
  const s = `S${String(season).padStart(2, "0")}`;
  const e = `E${String(episode).padStart(2, "0")}`;
  if (end && end > episode) {
    return `${s}${e}–E${String(end).padStart(2, "0")}`;
  }
  return `${s}${e}`;
}

export function EpisodeReviewTable({ store }: { store: StudioStore }) {
  const [expandedId, setExpandedId] = useState<string | null>(null);
  const [showSkipped, setShowSkipped] = useState(false);

  const {
    episodes,
    skippedSamples,
    artwork,
    existingCheckNote,
    updateEpisode,
    setAllEpisodesEnabled,
    restoreSkippedSample,
    setStep,
  } = store;

  const enabledCount = episodes.filter((e) => e.enabled).length;
  const totalAudio = episodes
    .filter((e) => e.enabled)
    .reduce((s, e) => s + e.audio_tracks.filter((a) => a.enabled).length, 0);
  const totalSubs = episodes
    .filter((e) => e.enabled)
    .reduce((s, e) => s + e.subtitle_tracks.filter((x) => x.enabled).length, 0);

  const updateAudioTrack = (
    epId: string,
    trackId: string,
    patch: Partial<EditableAudioTrack>,
  ) => {
    updateEpisode(epId, (ep) => ({
      ...ep,
      audio_tracks: ep.audio_tracks.map((a) => {
        if (patch.is_default) {
          return a.id === trackId
            ? { ...a, ...patch, is_default: true }
            : { ...a, is_default: false };
        }
        return a.id === trackId ? { ...a, ...patch } : a;
      }),
    }));
  };

  const updateSubTrack = (
    epId: string,
    trackId: string,
    patch: Partial<EditableSubtitleTrack>,
  ) => {
    updateEpisode(epId, (ep) => ({
      ...ep,
      subtitle_tracks: ep.subtitle_tracks.map((s) =>
        s.id === trackId ? { ...s, ...patch } : s,
      ),
    }));
  };

  return (
    <div className="studio-step">
      {/* Summary toolbar */}
      <div className="studio-review-bar">
        <div className="studio-badges">
          <Badge tone="accent">
            Выбрано {enabledCount} / {episodes.length} серий
          </Badge>
          <Badge tone="neutral">Озвучек: {totalAudio}</Badge>
          <Badge tone="neutral">Субтитров: {totalSubs}</Badge>
          {skippedSamples.length > 0 ? (
            <button
              type="button"
              className="studio-pill-btn"
              onClick={() => setShowSkipped((v) => !v)}
            >
              Отсеяно сэмплов: {skippedSamples.length} {showSkipped ? "▲" : "▼"}
            </button>
          ) : null}
        </div>
        <div className="studio-inline-actions">
          <Button variant="ghost" size="sm" onClick={() => setAllEpisodesEnabled(true)}>
            Включить все
          </Button>
          <Button variant="ghost" size="sm" onClick={() => setAllEpisodesEnabled(false)}>
            Снять все
          </Button>
        </div>
      </div>

      {existingCheckNote ? (
        <div className="studio-alert">{existingCheckNote}</div>
      ) : null}

      {/* Skipped samples drawer */}
      {showSkipped && skippedSamples.length > 0 ? (
        <section className="studio-card">
          <div className="studio-card-head">
            <div>
              <h3>Отсеянные файлы ({skippedSamples.length})</h3>
              <p className="hint">Если парсер ошибочно отсеял нужную серию — верните её в очередь.</p>
            </div>
          </div>
          <div className="studio-samples-list">
            {skippedSamples.map((s) => (
              <div key={s.path} className="studio-sample-row">
                <div>
                  <strong>{s.file_name}</strong>
                  <span className="hint">
                    {" "}
                    · {formatBytes(s.size_bytes)} · {s.reason}
                  </span>
                </div>
                <Button
                  variant="secondary"
                  size="sm"
                  onClick={() => restoreSkippedSample(s)}
                >
                  Вернуть
                </Button>
              </div>
            ))}
          </div>
        </section>
      ) : null}

      {/* Episode table */}
      <div className="studio-table-wrap">
        <table className="studio-table">
          <thead>
            <tr>
              <th style={{ width: 36 }}>✓</th>
              <th>Сезон / Серия</th>
              <th>Название</th>
              <th>Параметры видео</th>
              <th>Дорожки</th>
              <th>Статус</th>
              <th style={{ width: 80 }} />
            </tr>
          </thead>
          <tbody>
            {episodes.map((ep) => {
              const expanded = expandedId === ep.id;
              const enabledAudio = ep.audio_tracks.filter((a) => a.enabled).length;
              const enabledSubs = ep.subtitle_tracks.filter((s) => s.enabled).length;
              return (
                <EpisodeRowGroup
                  key={ep.id}
                  ep={ep}
                  expanded={expanded}
                  enabledAudio={enabledAudio}
                  enabledSubs={enabledSubs}
                  onToggleExpand={() => setExpandedId(expanded ? null : ep.id)}
                  onUpdate={(updater) => updateEpisode(ep.id, updater)}
                  onUpdateAudio={(tid, patch) => updateAudioTrack(ep.id, tid, patch)}
                  onUpdateSub={(tid, patch) => updateSubTrack(ep.id, tid, patch)}
                />
              );
            })}
          </tbody>
        </table>
      </div>

      {/* Artwork detected */}
      {artwork.length > 0 ? (
        <section className="studio-card">
          <div className="studio-card-head">
            <div>
              <h3>Найденные обложки ({artwork.length})</h3>
              <p className="hint">
                Постеры из папки можно прикрепить к карточке тайтла в каталоге через вкладку «Управление каталогом».
              </p>
            </div>
          </div>
          <div className="studio-badges">
            {artwork.map((art) => (
              <Badge key={art.path} tone="neutral">
                {art.kind}: {art.file_name}
              </Badge>
            ))}
          </div>
        </section>
      ) : null}

      <div className="studio-footer-actions">
        <Button variant="secondary" onClick={() => setStep(1)}>
          ← Назад
        </Button>
        <Button
          variant="primary"
          disabled={enabledCount === 0}
          onClick={() => setStep(4)}
        >
          Настроить кодирование ({enabledCount} сер.) →
        </Button>
      </div>
    </div>
  );
}

function EpisodeRowGroup({
  ep,
  expanded,
  enabledAudio,
  enabledSubs,
  onToggleExpand,
  onUpdate,
  onUpdateAudio,
  onUpdateSub,
}: {
  ep: StudioStore["episodes"][number];
  expanded: boolean;
  enabledAudio: number;
  enabledSubs: number;
  onToggleExpand: () => void;
  onUpdate: (updater: (ep: StudioStore["episodes"][number]) => StudioStore["episodes"][number]) => void;
  onUpdateAudio: (trackId: string, patch: Partial<EditableAudioTrack>) => void;
  onUpdateSub: (trackId: string, patch: Partial<EditableSubtitleTrack>) => void;
}) {
  return (
    <>
      <tr className={!ep.enabled ? "studio-row-muted" : undefined}>
        <td>
          <input
            type="checkbox"
            checked={ep.enabled}
            onChange={(e) => onUpdate((cur) => ({ ...cur, enabled: e.target.checked }))}
            aria-label={`Включить ${ep.file_name}`}
          />
        </td>
        <td>
          <div className="studio-ep-nums">
            <span className="studio-ep-code">
              {formatEpisodeCode(ep.season, ep.episode, ep.episode_end)}
            </span>
            <div className="studio-ep-inputs">
              <input
                type="number"
                className="studio-num-input"
                min={0}
                value={ep.season}
                title="Сезон"
                onChange={(e) =>
                  onUpdate((cur) => ({
                    ...cur,
                    season: Math.max(0, parseInt(e.target.value || "0", 10)),
                  }))
                }
              />
              <span>×</span>
              <input
                type="number"
                className="studio-num-input"
                min={0}
                value={ep.episode}
                title="Серия"
                onChange={(e) =>
                  onUpdate((cur) => ({
                    ...cur,
                    episode: Math.max(0, parseInt(e.target.value || "0", 10)),
                  }))
                }
              />
            </div>
          </div>
        </td>
        <td>
          <input
            type="text"
            className="studio-text-input"
            value={ep.parsed_title}
            onChange={(e) =>
              onUpdate((cur) => ({ ...cur, parsed_title: e.target.value }))
            }
          />
          <div className="hint studio-ellipsis" title={ep.file_name}>
            {ep.file_name} · {formatBytes(ep.size_bytes)}
          </div>
        </td>
        <td>
          <div className="studio-vid-specs">
            <span>
              {ep.height > 0 ? `${ep.width}×${ep.height}` : "—"} · {formatDuration(ep.duration_sec)}
            </span>
            <span className="hint">
              {ep.fps.toFixed(2)} fps
              {ep.hdr_kind !== "sdr" ? ` · ${ep.hdr_kind.toUpperCase()}` : ""}
              {ep.is_10bit ? " · 10-bit" : ""}
              {ep.is_vfr ? " · VFR" : ""}
            </span>
          </div>
        </td>
        <td>
          <div className="studio-badges">
            <Badge tone={enabledAudio > 0 ? "accent" : "neutral"}>
              Аудио {enabledAudio}
            </Badge>
            <Badge tone="neutral">Subs {enabledSubs}</Badge>
            {ep.font_names.length > 0 ? (
              <Badge tone="neutral">Шрифты {ep.font_names.length}</Badge>
            ) : null}
          </div>
        </td>
        <td>
          {ep.probe_error ? (
            <Badge tone="danger">Ошибка</Badge>
          ) : ep.in_s3_asset_id ? (
            <Badge tone="neutral">В S3 ({ep.in_s3_quality || "ok"})</Badge>
          ) : ep.warnings.length > 0 ? (
            <Badge tone="accent" className="studio-badge-warn">
              Замечания ({ep.warnings.length})
            </Badge>
          ) : (
            <Badge tone="accent">Готова</Badge>
          )}
        </td>
        <td>
          <Button variant="ghost" size="sm" onClick={onToggleExpand}>
            {expanded ? "Свернуть" : "Настроить"}
          </Button>
        </td>
      </tr>

      {expanded ? (
        <tr className="studio-expanded-row">
          <td colSpan={7}>
            <div className="studio-expanded-body">
              {ep.warnings.length > 0 ? (
                <div className="studio-badges">
                  {ep.warnings.map((w) => (
                    <Badge key={w} tone="neutral">
                      {w}
                    </Badge>
                  ))}
                </div>
              ) : null}

              {/* Audio tracks */}
              <div className="studio-subsection">
                <div className="studio-subsection-head">
                  <strong>Аудиодорожки ({ep.audio_tracks.length})</strong>
                  {ep.alt_video_count > 0 ? (
                    <span className="hint">
                      Найдено альтернативных видеофайлов для импорта озвучек: {ep.alt_video_count}
                    </span>
                  ) : null}
                </div>
                {ep.audio_tracks.length === 0 ? (
                  <p className="hint">Встроенных или внешних аудиодорожек не найдено.</p>
                ) : (
                  <div className="studio-track-list">
                    {ep.audio_tracks.map((a) => (
                      <div key={a.id} className="studio-track-row">
                        <input
                          type="checkbox"
                          checked={a.enabled}
                          onChange={(e) => onUpdateAudio(a.id, { enabled: e.target.checked })}
                        />
                        <input
                          type="text"
                          className="studio-text-input"
                          value={a.label}
                          placeholder="Название озвучки"
                          onChange={(e) => onUpdateAudio(a.id, { label: e.target.value })}
                        />
                        <input
                          type="text"
                          className="studio-short-input"
                          value={a.language}
                          placeholder="ru"
                          onChange={(e) => onUpdateAudio(a.id, { language: e.target.value })}
                        />
                        <input
                          type="text"
                          className="studio-short-input"
                          value={a.slug}
                          placeholder="ru_dub"
                          onChange={(e) => onUpdateAudio(a.id, { slug: e.target.value })}
                        />
                        <input
                          type="number"
                          className="studio-short-input"
                          value={a.offset_ms}
                          step={50}
                          title="Сдвиг A/V (мс)"
                          onChange={(e) =>
                            onUpdateAudio(a.id, {
                              offset_ms: parseInt(e.target.value || "0", 10),
                            })
                          }
                        />
                        <label className="studio-inline-check">
                          <input
                            type="radio"
                            name={`def_audio_${ep.id}`}
                            checked={a.is_default}
                            onChange={() => onUpdateAudio(a.id, { is_default: true })}
                          />
                          По умолч.
                        </label>
                        <Badge tone="neutral">
                          {a.source_kind} · {a.codec_name}
                        </Badge>
                      </div>
                    ))}
                  </div>
                )}
              </div>

              {/* Subtitle tracks */}
              <div className="studio-subsection">
                <strong>Субтитры ({ep.subtitle_tracks.length})</strong>
                {ep.subtitle_tracks.length === 0 ? (
                  <p className="hint">Субтитров не найдено.</p>
                ) : (
                  <div className="studio-track-list">
                    {ep.subtitle_tracks.map((s) => (
                      <div key={s.id} className="studio-track-row">
                        <input
                          type="checkbox"
                          checked={s.enabled}
                          disabled={s.is_bitmap}
                          onChange={(e) => onUpdateSub(s.id, { enabled: e.target.checked })}
                        />
                        <input
                          type="text"
                          className="studio-text-input"
                          value={s.label}
                          onChange={(e) => onUpdateSub(s.id, { label: e.target.value })}
                        />
                        <input
                          type="text"
                          className="studio-short-input"
                          value={s.language}
                          onChange={(e) => onUpdateSub(s.id, { language: e.target.value })}
                        />
                        <input
                          type="text"
                          className="studio-short-input"
                          value={s.slug}
                          onChange={(e) => onUpdateSub(s.id, { slug: e.target.value })}
                        />
                        <label className="studio-inline-check">
                          <input
                            type="checkbox"
                            checked={s.generate_hls_vtt}
                            disabled={s.is_bitmap}
                            onChange={(e) =>
                              onUpdateSub(s.id, { generate_hls_vtt: e.target.checked })
                            }
                          />
                          HLS VTT
                        </label>
                        <Badge tone={s.is_bitmap ? "danger" : "neutral"}>
                          {s.is_bitmap ? "bitmap (no VTT)" : `${s.source_kind} · ${s.codec_name}`}
                        </Badge>
                      </div>
                    ))}
                  </div>
                )}
              </div>
            </div>
          </td>
        </tr>
      ) : null}
    </>
  );
}
