import { useState } from "react";
import { Badge, Button, Input, ProgressBar, Spinner } from "../../../design/primitives";
import { formatBytes } from "../../../lib/format";
import type { ScanMode } from "../types";
import type { StudioStore } from "../useStudioStore";

const SCAN_MODES: Array<{ value: ScanMode; label: string; desc: string }> = [
  { value: "single", label: "Одиночный файл", desc: "Фильм или одна серия" },
  { value: "season", label: "Папка сезона", desc: "Плоский сезон с озвучками и субтитрами" },
  { value: "series", label: "Папка сериала", desc: "Несколько сезонов и вложенные папки озвучек" },
];

export function SourcePickerStep({ store }: { store: StudioStore }) {
  const [showManualId, setShowManualId] = useState(false);

  const {
    env,
    envLoading,
    envError,
    ffmpegDownloading,
    downloadFfmpeg,
    refreshEnvironment,
    browseCustomFfmpeg,
    resumableJobs,
    resumeSavedJob,
    scanMode,
    setScanMode,
    selectedPath,
    setSelectedPath,
    dragActive,
    browseFolder,
    browseFiles,
    selectedMedia,
    setSelectedMedia,
    manualMediaId,
    setManualMediaId,
    mediaSearchQuery,
    mediaSearchResults,
    mediaSearching,
    runMediaSearch,
    releaseName,
    setReleaseName,
    releaseGroup,
    setReleaseGroup,
    probeError,
    runScanAndProbe,
  } = store;

  return (
    <div className="studio-step">
      {/* Environment status bar */}
      <section className="studio-card">
        <div className="studio-card-head">
          <div>
            <h3>Инструменты FFmpeg / FFprobe</h3>
            <p className="hint">
              {env?.available
                ? env.version ?? "FFmpeg готов к работе"
                : "FFmpeg не найден — укажите путь или скачайте закреплённую сборку в %LOCALAPPDATA%\\ru.tedeshi.seans\\ffmpeg\\"}
            </p>
          </div>
          <div className="studio-inline-actions">
            <Button
              variant="secondary"
              size="sm"
              onClick={() => void refreshEnvironment()}
              disabled={envLoading}
            >
              {envLoading ? "Проверка…" : "Перепроверить GPU/CPU"}
            </Button>
            <Button variant="secondary" size="sm" onClick={() => void browseCustomFfmpeg()}>
              Указать ffmpeg.exe
            </Button>
            {!env?.available ? (
              <Button
                variant="primary"
                size="sm"
                onClick={() => void downloadFfmpeg()}
                disabled={ffmpegDownloading !== null}
              >
                Скачать FFmpeg
              </Button>
            ) : null}
          </div>
        </div>

        {ffmpegDownloading ? (
          <ProgressBar
            label={
              ffmpegDownloading.total
                ? `Скачивание FFmpeg: ${formatBytes(ffmpegDownloading.downloaded)} / ${formatBytes(ffmpegDownloading.total)}`
                : `Скачивание FFmpeg: ${formatBytes(ffmpegDownloading.downloaded)}`
            }
            value={
              ffmpegDownloading.total && ffmpegDownloading.total > 0
                ? Math.round((ffmpegDownloading.downloaded / ffmpegDownloading.total) * 100)
                : 10
            }
          />
        ) : null}

        {env?.available ? (
          <div className="studio-badges">
            <Badge tone="accent">zscale {env.has_zscale ? "✓" : "✕"}</Badge>
            <Badge tone="accent">tonemap {env.has_tonemap ? "✓" : "✕"}</Badge>
            <Badge tone="accent">deband {env.has_deband ? "✓" : "✕"}</Badge>
            <Badge tone="neutral">libwebp {env.has_libwebp ? "✓" : "✕"}</Badge>
            {env.encoders
              .filter((e) => e.smoke_ok)
              .map((e) => (
                <Badge key={e.name} tone={e.is_gpu ? "accent" : "neutral"}>
                  {e.name}
                </Badge>
              ))}
          </div>
        ) : null}

        {envError ? <div className="studio-alert studio-alert-error">{envError}</div> : null}
      </section>

      {/* Resumable jobs banner */}
      {resumableJobs.length > 0 ? (
        <section className="studio-card studio-card-highlight">
          <div className="studio-card-head">
            <div>
              <h3>Незавершённые задачи студии ({resumableJobs.length})</h3>
              <p className="hint">
                Чекпоинты сохранены на диске — уже скомпилированные серии и загруженные сегменты будут пропущены.
              </p>
            </div>
          </div>
          <div className="studio-resumable-list">
            {resumableJobs.map((job) => (
              <div key={job.job_id} className="studio-resumable-row">
                <div className="studio-resumable-info">
                  <strong>{job.media_title || job.release_name || job.job_id}</strong>
                  <span className="hint">
                    Готово {job.completed_episodes} из {job.total_episodes} · осталось {job.remaining_episodes}
                    {job.failed_episodes > 0 ? ` · ошибок: ${job.failed_episodes}` : ""}
                  </span>
                </div>
                <Button
                  variant="primary"
                  size="sm"
                  onClick={() => void resumeSavedJob(job.job_id)}
                >
                  Возобновить
                </Button>
              </div>
            ))}
          </div>
        </section>
      ) : null}

      {/* Source selection + Drag-and-Drop */}
      <section className="studio-card">
        <h3>1. Источник видео</h3>
        <div className="studio-mode-grid">
          {SCAN_MODES.map((m) => (
            <button
              key={m.value}
              type="button"
              className={`studio-mode-card${scanMode === m.value ? " studio-mode-card-active" : ""}`}
              onClick={() => setScanMode(m.value)}
            >
              <strong>{m.label}</strong>
              <span>{m.desc}</span>
            </button>
          ))}
        </div>

        <div className={`studio-dropzone${dragActive ? " studio-dropzone-active" : ""}`}>
          <p>
            {dragActive
              ? "Отпустите файл или папку здесь…"
              : "Перетащите файл или папку из Проводника Windows либо выберите вручную:"}
          </p>
          <div className="studio-inline-actions">
            <Button variant="primary" onClick={() => void browseFolder()}>
              Выбрать папку
            </Button>
            <Button variant="secondary" onClick={() => void browseFiles()}>
              Выбрать видеофайл
            </Button>
          </div>
          <Input
            label="Путь к файлу или папке"
            placeholder="D:\Anime\Frieren\Season 1\"
            value={selectedPath}
            onChange={(e) => setSelectedPath(e.target.value)}
          />
        </div>
      </section>

      {/* Media Item binding + Release metadata */}
      <section className="studio-card">
        <div className="studio-card-head">
          <div>
            <h3>2. Карточка в каталоге Seans</h3>
            <p className="hint">
              Найдите существующий тайтл в базе или введите его UUID.
            </p>
          </div>
          <Button
            variant="ghost"
            size="sm"
            onClick={() => setShowManualId((v) => !v)}
          >
            {showManualId ? "Скрыть ручной ID" : "Ввести ID вручную"}
          </Button>
        </div>

        {selectedMedia ? (
          <div className="studio-selected-media">
            <div>
              <strong>{selectedMedia.title}</strong>
              <span className="hint">
                {" "}
                {selectedMedia.year ? `(${selectedMedia.year})` : ""} · ID:{" "}
                <code>{selectedMedia.id}</code>
              </span>
            </div>
            <Button
              variant="ghost"
              size="sm"
              onClick={() => setSelectedMedia(null)}
            >
              Сменить
            </Button>
          </div>
        ) : (
          <div className="studio-search-box">
            <div className="studio-search-row">
              <Input
                placeholder="Поиск по названию (например: Frieren, Интерстеллар…)"
                value={mediaSearchQuery}
                onChange={(e) => void runMediaSearch(e.target.value)}
              />
              {mediaSearching ? <Spinner label="Поиск…" /> : null}
            </div>
            {mediaSearchResults.length > 0 ? (
              <div className="studio-search-results">
                {mediaSearchResults.map((item) => (
                  <button
                    key={item.id}
                    type="button"
                    className="studio-search-result-item"
                    onClick={() => {
                      setSelectedMedia(item);
                      setManualMediaId(item.id);
                    }}
                  >
                    <strong>{item.title}</strong>
                    <span className="hint">
                      {item.year ?? "—"} · {item.kp_type} · <code>{item.id}</code>
                    </span>
                  </button>
                ))}
              </div>
            ) : null}
          </div>
        )}

        {showManualId ? (
          <Input
            label="Media Item ID (UUID)"
            placeholder="11111111-1111-1111-1111-111111111111"
            value={manualMediaId}
            onChange={(e) => {
              setManualMediaId(e.target.value);
              setSelectedMedia(null);
            }}
          />
        ) : null}

        <div className="studio-grid-2">
          <Input
            label="Название релиза"
            placeholder="AniLibria / SubsPlease 1080p"
            value={releaseName}
            onChange={(e) => setReleaseName(e.target.value)}
          />
          <Input
            label="Релиз-группа"
            placeholder="AniLibria"
            value={releaseGroup}
            onChange={(e) => setReleaseGroup(e.target.value)}
          />
        </div>
      </section>

      {probeError ? <div className="studio-alert studio-alert-error">{probeError}</div> : null}

      <div className="studio-footer-actions">
        <Button
          variant="primary"
          disabled={!selectedPath.trim() || !env?.available}
          onClick={() => void runScanAndProbe()}
        >
          Сканировать и запустить ffprobe →
        </Button>
      </div>
    </div>
  );
}
