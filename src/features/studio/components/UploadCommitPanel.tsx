import { Badge, Button, ProgressBar } from "../../../design/primitives";
import { formatBytes } from "../../../lib/format";
import { ROUTES } from "../../../lib/routeResolver";
import type { StudioStore } from "../useStudioStore";

export function UploadCommitPanel({ store }: { store: StudioStore }) {
  const { jobProgress, episodes, effectiveMediaId, selectedMedia, controlJob, setStep, resetWizard } =
    store;

  const states = jobProgress?.episode_states ?? [];

  const statusLabel = (status: string) => {
    switch (status) {
      case "committed":
        return "Опубликовано";
      case "uploaded":
        return "Загружено";
      case "uploading":
        return "Загрузка PUT";
      case "encoded":
        return "Скомпилировано";
      case "encoding":
        return "Компиляция";
      case "skipped":
        return "Пропущено";
      case "failed":
        return "Ошибка";
      default:
        return "Ожидание";
    }
  };

  return (
    <div className="studio-step">
      <section className="studio-card">
        <div className="studio-card-head">
          <div>
            <h3>Загрузка в S3 и коммит в каталог</h3>
            <p className="hint">
              Порядок загрузки: сегменты и плейлисты → <code>checksums.sha256</code> → строго последним <code>manifest.json</code> → <code>commit</code> на бэкенд.
            </p>
          </div>
          <div className="studio-inline-actions">
            {effectiveMediaId ? (
              <a className="btn btn-primary" href={ROUTES.media(effectiveMediaId)}>
                Открыть карточку «{selectedMedia?.title || effectiveMediaId}»
              </a>
            ) : null}
          </div>
        </div>

        <ProgressBar
          label={`Общий прогресс: ${Math.round(jobProgress?.overall_pct ?? 0)}% (${jobProgress?.done_episodes ?? 0} / ${jobProgress?.total_episodes ?? episodes.filter((e) => e.enabled).length})`}
          value={jobProgress?.overall_pct ?? 0}
        />

        {states.length > 0 ? (
          <div className="studio-table-wrap">
            <table className="studio-table">
              <thead>
                <tr>
                  <th>Серия</th>
                  <th>Файл</th>
                  <th>Артефакты / S3</th>
                  <th>Статус</th>
                </tr>
              </thead>
              <tbody>
                {states.map((st) => (
                  <tr key={st.ep_idx}>
                    <td>
                      {st.season === 0 && st.episode === 0
                        ? "Фильм"
                        : `S${String(st.season).padStart(2, "0")}E${String(st.episode).padStart(2, "0")}`}
                    </td>
                    <td className="studio-ellipsis" title={st.file_name}>
                      {st.file_name}
                      {st.asset_id ? (
                        <div className="hint">
                          asset: <code>{st.asset_id.slice(0, 8)}…</code>
                        </div>
                      ) : null}
                    </td>
                    <td>
                      <div>
                        {st.total_files > 0 ? `${st.uploaded_files.length} / ${st.total_files} файлов` : "—"}
                        {st.total_bytes > 0 ? ` · ${formatBytes(st.total_bytes)}` : ""}
                      </div>
                      {st.error ? <div className="input-error">{st.error}</div> : null}
                    </td>
                    <td>
                      <Badge
                        tone={
                          st.status === "committed"
                            ? "accent"
                            : st.status === "failed"
                              ? "danger"
                              : "neutral"
                        }
                      >
                        {statusLabel(st.status)}
                      </Badge>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        ) : (
          <p className="hint">Данные о загрузке появятся после запуска конвейера.</p>
        )}
      </section>

      <div className="studio-footer-actions">
        <Button variant="secondary" onClick={() => setStep(5)}>
          ← К прогрессу и логам
        </Button>
        {jobProgress?.status === "failed" ? (
          <Button variant="primary" onClick={() => void controlJob("resume")}>
            Повторить и догрузить
          </Button>
        ) : null}
        <Button variant="secondary" onClick={resetWizard}>
          Создать новую задачу
        </Button>
      </div>
    </div>
  );
}
