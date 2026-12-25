/**
 * Hidden Admin Studio (`#/admin`, «Студия»).
 *
 * Visible strictly to `user.is_admin === true` (enforced in both `App.tsx` and backend
 * `/api/admin/*`). Exposes the 6-step fMP4 HLS v7 compiler & presigned S3 uploader
 * alongside the day-to-day «Управление каталогом» subtab.
 */

import { useAuth } from "../features/auth";
import { CatalogManagerPanel } from "../features/studio/components/CatalogManagerPanel";
import { CompileQueueView } from "../features/studio/components/CompileQueueView";
import { EncoderPresetPanel } from "../features/studio/components/EncoderPresetPanel";
import { EpisodeReviewTable } from "../features/studio/components/EpisodeReviewTable";
import { SourcePickerStep } from "../features/studio/components/SourcePickerStep";
import { UploadCommitPanel } from "../features/studio/components/UploadCommitPanel";
import type { StudioStep } from "../features/studio/types";
import { useStudioStore } from "../features/studio/useStudioStore";
import "../features/studio/studio.css";

const STEP_ITEMS: Array<{ id: StudioStep; label: string }> = [
  { id: 1, label: "1. Источник" },
  { id: 2, label: "2. Инспекция" },
  { id: 3, label: "3. Серии и дорожки" },
  { id: 4, label: "4. Пресет и GPU/CPU" },
  { id: 5, label: "5. Компиляция" },
  { id: 6, label: "6. Загрузка и коммит" },
];

export function AdminStudioScreen() {
  const { user } = useAuth();
  const store = useStudioStore();

  if (user?.is_admin !== true) {
    return null;
  }

  const canNavigateToStep = (target: StudioStep): boolean => {
    if (target <= store.step) return true;
    if (target === 3 && store.episodes.length > 0) return true;
    if (target === 4 && store.episodes.some((e) => e.enabled)) return true;
    if ((target === 5 || target === 6) && store.jobProgress !== null) return true;
    return false;
  };

  return (
    <section className="screen studio-screen">
      <header className="screen-header">
        <h1>Студия</h1>
        <p className="lede">
          Локальный компилятор fMP4 HLS v7 (GPU/CPU FFmpeg), сканер аниме-папок и загрузка на presigned PUT в <code>s3.buckets.ru</code>.
        </p>
      </header>

      <div className="screen-body">
        <div className="studio-tabs" role="tablist" aria-label="Разделы Студии">
          <button
            type="button"
            role="tab"
            aria-selected={store.activeTab === "upload"}
            className={`studio-tab${store.activeTab === "upload" ? " studio-tab-active" : ""}`}
            onClick={() => store.setActiveTab("upload")}
          >
            Загрузка HLS
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={store.activeTab === "catalog"}
            className={`studio-tab${store.activeTab === "catalog" ? " studio-tab-active" : ""}`}
            onClick={() => store.setActiveTab("catalog")}
          >
            Управление каталогом
          </button>
        </div>

        {store.activeTab === "catalog" ? (
          <CatalogManagerPanel />
        ) : (
          <>
            <nav className="studio-stepper" aria-label="Шаги компиляции">
              {STEP_ITEMS.map((item) => {
                const active = store.step === item.id;
                const done = store.step > item.id;
                return (
                  <button
                    key={item.id}
                    type="button"
                    className={`studio-step-pill${active ? " studio-step-pill-active" : ""}${done ? " studio-step-pill-done" : ""}`}
                    disabled={!canNavigateToStep(item.id)}
                    onClick={() => store.setStep(item.id)}
                  >
                    {item.label}
                  </button>
                );
              })}
            </nav>

            {store.step === 1 ? <SourcePickerStep store={store} /> : null}

            {store.step === 2 ? (
              <div className="studio-card">
                <h3>Инспекция исходников (ffprobe)</h3>
                <p className="lede">{store.probeStatus || "Сканирование файлов…"}</p>
              </div>
            ) : null}

            {store.step === 3 ? <EpisodeReviewTable store={store} /> : null}
            {store.step === 4 ? <EncoderPresetPanel store={store} /> : null}
            {store.step === 5 ? <CompileQueueView store={store} /> : null}
            {store.step === 6 ? <UploadCommitPanel store={store} /> : null}
          </>
        )}
      </div>
    </section>
  );
}
