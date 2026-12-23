import { useState } from "react";
import { Badge, Button, ProgressBar } from "../../../design/primitives";
import { formatBytes } from "../../../lib/format";
import {
  formatBitrateKbps,
  formatBytesSpeed,
  formatEta,
} from "../studioHelpers";
import type { StudioStore } from "../useStudioStore";

const STAGE_LABELS: Record<string, string> = {
  probe: "Инспекция ffprobe",
  scrub: "Спрайты 5×5 и thumbnails.vtt",
  manifest: "Master.m3u8, SHA-256 и manifest.json",
};

function formatStage(stage: string, rung: string | null): string {
  if (STAGE_LABELS[stage]) return STAGE_LABELS[stage];
  if (stage.startsWith("video_")) {
    return `Кодирование видео (${rung ?? stage.slice(6)})`;
  }
  if (stage.startsWith("audio_")) {
    return `Кодирование озвучки (${stage.slice(6)})`;
  }
  return stage;
}

export function CompileQueueView({ store }: { store: StudioStore }) {
  const [showLog, setShowLog] = useState(true);
  const { activeJobId, jobProgress, logs, controlJob, jobError, setStep, resetWizard } = store;

  const status = jobProgress?.status ?? "running";
  const active = jobProgress?.active ?? null;
  const upload = jobProgress?.upload ?? null;

  const statusBadgeTone =
    status === "completed"
      ? "accent"
      : status === "failed" || status === "cancelled"
        ? "danger"
        : "neutral";

  const statusText =
    status === "running"
      ? "Выполняется (encode ‖ upload)"
      : status === "paused"
        ? "На паузе (чекпоинт сохранён)"
        : status === "completed"
          ? "Завершено"
          : status === "cancelled"
            ? "Отменено"
            : "Завершено с ошибками";

  return (
    <div className="studio-step">
      <section className="studio-card">
        <div className="studio-card-head">
          <div>
            <div className="studio-inline-actions">
              <h3>Конвейер компиляции и загрузки</h3>
              <Badge tone={statusBadgeTone}>{statusText}</Badge>
            </div>
            <p className="hint">
              Задача: <code>{activeJobId ?? "—"}</code> · Готово{" "}
              {jobProgress?.done_episodes ?? 0} из {jobProgress?.total_episodes ?? store.episodes.filter((e) => e.enabled).length} серий
              {jobProgress?.skipped_episodes ? ` (пропущено: ${jobProgress.skipped_episodes})` : ""}
              {jobProgress?.failed_episodes ? ` (ошибок: ${jobProgress.failed_episodes})` : ""}
            </p>
          </div>

          <div className="studio-inline-actions">
            {status === "running" ? (
              <>
                <Button
                  variant="secondary"
                  size="sm"
                  onClick={() => void controlJob("skip_current")}
                >
                  Пропустить серию
                </Button>
                <Button
                  variant="secondary"
                  size="sm"
                  onClick={() => void controlJob("pause")}
                >
                  Пауза
                </Button>
                <Button
                  variant="danger"
                  size="sm"
                  onClick={() => void controlJob("cancel")}
                >
                  Отменить всё
                </Button>
              </>
            ) : status === "paused" || status === "failed" ? (
              <>
                <Button
                  variant="primary"
                  size="sm"
                  onClick={() => void controlJob("resume")}
                >
                  Возобновить с чекпоинта
                </Button>
                <Button
                  variant="danger"
                  size="sm"
                  onClick={() => void controlJob("cancel")}
                >
                  Отменить
                </Button>
              </>
            ) : (
              <Button variant="secondary" size="sm" onClick={resetWizard}>
                Новая загрузка
              </Button>
            )}
          </div>
        </div>

        <ProgressBar
          label={`Общий прогресс сезона: ${Math.round(jobProgress?.overall_pct ?? 0)}%`}
          value={jobProgress?.overall_pct ?? 0}
        />

        {active ? (
          <div className="studio-active-panel">
            <div className="studio-active-head">
              <strong>
                {active.season === 0 && active.episode === 0
                  ? "Фильм"
                  : `S${String(active.season).padStart(2, "0")}E${String(active.episode).padStart(2, "0")}`}{" "}
                · {active.file_name}
              </strong>
              <Badge tone="accent">{formatStage(active.stage, active.rung)}</Badge>
            </div>
            <ProgressBar
              label={`${active.pct.toFixed(1)}%${active.eta_sec ? ` · осталось ~${formatEta(active.eta_sec)}` : ""}`}
              value={active.pct}
            />
            <div className="studio-metrics-row">
              <span>FPS: <strong>{active.fps > 0 ? active.fps.toFixed(1) : "—"}</strong></span>
              <span>Скорость: <strong>{active.speed > 0 ? `${active.speed.toFixed(2)}x` : "—"}</strong></span>
              <span>Битрейт: <strong>{formatBitrateKbps(active.bitrate_kbps)}</strong></span>
            </div>
          </div>
        ) : null}

        {upload ? (
          <div className="studio-active-panel studio-upload-active">
            <div className="studio-active-head">
              <strong>S3 PUT: {upload.file_name}</strong>
              <Badge tone="accent">
                {upload.files_done} / {upload.files_total} файлов · {formatBytes(upload.uploaded_bytes)} / {formatBytes(upload.total_bytes)} · {formatBytesSpeed(upload.bytes_per_sec)}
                {upload.active_workers ? ` · ${upload.active_workers} пот.` : ""}
              </Badge>
            </div>
            <ProgressBar
              label={`${Math.round(upload.total_bytes > 0 ? (upload.uploaded_bytes / upload.total_bytes) * 100 : 0)}%`}
              value={
                upload.total_bytes > 0
                  ? (upload.uploaded_bytes / upload.total_bytes) * 100
                  : 0
              }
            />
          </div>
        ) : null}
      </section>

      {jobError ? <div className="studio-alert studio-alert-error">{jobError}</div> : null}

      {/* Live FFmpeg / Pipeline log */}
      <section className="studio-card">
        <div className="studio-card-head">
          <h3>Журнал FFmpeg и конвейера ({logs.length})</h3>
          <Button variant="ghost" size="sm" onClick={() => setShowLog((v) => !v)}>
            {showLog ? "Свернуть" : "Развернуть"}
          </Button>
        </div>
        {showLog ? (
          <div className="studio-log-box" role="log" aria-live="polite">
            {logs.length === 0 ? (
              <span className="hint">Ожидание вывода FFmpeg…</span>
            ) : (
              logs.map((line, idx) => (
                <div
                  key={`${idx}_${line.message.slice(0, 20)}`}
                  className={`studio-log-line studio-log-${line.level}`}
                >
                  {line.message}
                </div>
              ))
            )}
          </div>
        ) : null}
      </section>

      <div className="studio-footer-actions">
        {jobProgress ? (
          <Button variant="primary" onClick={() => setStep(6)}>
            Перейти к итогам загрузки →
          </Button>
        ) : null}
      </div>
    </div>
  );
}
