import { useMemo } from "react";
import { Badge, Button } from "../../../design/primitives";
import { formatBytes } from "../../../lib/format";
import { estimateStorage } from "../studioHelpers";
import type { EncoderPresetConfig, VideoProfile } from "../types";
import type { StudioStore } from "../useStudioStore";

const PRESET_CARDS: Array<{
  id: VideoProfile;
  title: string;
  desc: string;
  badge?: string;
}> = [
  {
    id: "sdr",
    title: "SDR Standard",
    desc: "H.264 240p–1080p (4 с), BT.709 zscale + error_diffusion",
  },
  {
    id: "hdr_to_sdr",
    title: "HDR10 → SDR",
    desc: "Тонмаппинг zscale + tonemap=mobius (PQ / HLG → BT.709)",
  },
  {
    id: "anime_10bit",
    title: "Anime 10-bit",
    desc: "deband в 10-bit + error_diffusion dither + AQ +25%",
  },
  {
    id: "hevc",
    title: "HEVC (hvc1)",
    desc: "H.265 Main/Main10 240p–1080p (-tag:v hvc1), ~40% легче",
  },
  {
    id: "fast_preview",
    title: "Fast Preview",
    desc: "Быстрая лестница 480p / 720p / 1080p",
  },
  {
    id: "single_1080p",
    title: "Single 1080p",
    desc: "Одна ступень до 1080p (авто-обрезка под высоту источника)",
  },
];

export function EncoderPresetPanel({ store }: { store: StudioStore }) {
  const { env, episodes, config, setConfig, setStep, startCompilation, startingJob, jobError } =
    store;

  const enabledCount = episodes.filter((e) => e.enabled).length;

  const estimate = useMemo(
    () => estimateStorage(episodes, config),
    [episodes, config],
  );

  const patchConfig = (patch: Partial<EncoderPresetConfig>) =>
    setConfig((prev) => ({ ...prev, ...patch }));

  return (
    <div className="studio-step">
      {/* GPU / CPU encoder matrix */}
      <section className="studio-card">
        <div className="studio-card-head">
          <div>
            <h3>Движок кодирования (GPU / CPU)</h3>
            <p className="hint">
              Доступность проверена 1-кадровым smoke-тестом FFmpeg. При отсутствии аппаратного кодера выберите libx264 / libx265.
            </p>
          </div>
        </div>
        <div className="studio-encoder-grid">
          {(env?.encoders ?? []).map((enc) => {
            const selected = config.video_encoder === enc.name;
            return (
              <button
                key={enc.name}
                type="button"
                disabled={!enc.smoke_ok}
                className={`studio-encoder-card${selected ? " studio-encoder-card-active" : ""}${!enc.smoke_ok ? " studio-encoder-card-disabled" : ""}`}
                onClick={() => patchConfig({ video_encoder: enc.name })}
                title={enc.detail ?? enc.label}
              >
                <div className="studio-encoder-top">
                  <strong>{enc.label}</strong>
                  <Badge tone={enc.smoke_ok ? (enc.is_gpu ? "accent" : "neutral") : "danger"}>
                    {enc.smoke_ok ? "OK" : "Недоступен"}
                  </Badge>
                </div>
                {enc.detail ? <span className="hint">{enc.detail}</span> : null}
              </button>
            );
          })}
        </div>
      </section>

      {/* Profile presets */}
      <section className="studio-card">
        <h3>Профиль кодирования</h3>
        <div className="studio-preset-grid">
          {PRESET_CARDS.map((p) => {
            const active = config.video_profile === p.id;
            return (
              <button
                key={p.id}
                type="button"
                className={`studio-mode-card${active ? " studio-mode-card-active" : ""}`}
                onClick={() => {
                  if (p.id === "hevc") {
                    const okHevc = (env?.encoders ?? []).filter((e) => e.is_hevc && e.smoke_ok);
                    const bestHevc = okHevc.find((e) => e.is_gpu) ?? okHevc[0];
                    patchConfig(
                      bestHevc
                        ? { video_profile: p.id, video_encoder: bestHevc.name }
                        : { video_profile: p.id },
                    );
                  } else {
                    patchConfig({ video_profile: p.id });
                  }
                }}
              >
                <strong>{p.title}</strong>
                <span>{p.desc}</span>
              </button>
            );
          })}
        </div>

        {config.video_profile === "hevc" &&
        !config.video_encoder.startsWith("hevc_") &&
        config.video_encoder !== "libx265" ? (
          <p className="hint">
            Выбран профиль HEVC, но активен H.264 кодер <code>{config.video_encoder}</code> — переключите кодер выше на NVENC HEVC / libx265 либо выберите SDR Standard.
          </p>
        ) : null}

        {config.video_profile === "anime_10bit" && config.video_encoder.startsWith("hevc_") || config.video_encoder === "libx265" ? (
          <label className="studio-inline-check">
            <input
              type="checkbox"
              checked={config.keep_10bit_hevc}
              onChange={(e) => patchConfig({ keep_10bit_hevc: e.target.checked })}
            />
            Сохранять 10-bit HEVC (main10 / p010le) вместо 8-bit dither
          </label>
        ) : null}
      </section>

      {/* Fine tuning */}
      <section className="studio-card">
        <h3>Параметры HLS и конвейера</h3>
        <div className="studio-grid-3">
          <label className="input-field">
            <span className="input-label">Длительность сегмента fMP4</span>
            <select
              className="input"
              value={config.segment_duration_sec}
              onChange={(e) =>
                patchConfig({ segment_duration_sec: Number(e.target.value) })
              }
            >
              <option value={4}>4 сек (быстрый seek)</option>
              <option value={6}>6 сек</option>
              <option value={8}>8 сек (оптимально VOD, рекомендуется)</option>
              <option value={10}>10 сек (макс. сжатие)</option>
            </select>
          </label>

          <label className="input-field">
            <span className="input-label">Битрейт аудио AAC</span>
            <select
              className="input"
              value={config.audio_bitrate_kbps}
              onChange={(e) =>
                patchConfig({ audio_bitrate_kbps: Number(e.target.value) })
              }
            >
              <option value={128}>128 kbps</option>
              <option value={160}>160 kbps (стандарт)</option>
              <option value={192}>192 kbps (фильмы / музыка)</option>
            </select>
          </label>

          <label className="input-field">
            <span className="input-label">Пресет CPU (libx264 / libx265)</span>
            <select
              className="input"
              value={config.cpu_preset}
              onChange={(e) => patchConfig({ cpu_preset: e.target.value })}
            >
              <option value="veryfast">veryfast</option>
              <option value="fast">fast</option>
              <option value="medium">medium</option>
              <option value="slow">slow</option>
            </select>
          </label>

          <label className="input-field">
            <span className="input-label">Параллельных кодирований</span>
            <select
              className="input"
              value={config.encode_concurrency}
              onChange={(e) =>
                patchConfig({ encode_concurrency: Number(e.target.value) })
              }
            >
              <option value={1}>1 (оптимально для NVENC)</option>
              <option value={2}>2 потока</option>
              <option value={3}>3 потока</option>
            </select>
          </label>

          <label className="input-field">
            <span className="input-label">Параллельных S3 PUT потоков</span>
            <select
              className="input"
              value={config.upload_concurrency}
              onChange={(e) =>
                patchConfig({ upload_concurrency: Number(e.target.value) })
              }
            >
              <option value={1}>1 поток (макс. стабильность)</option>
              <option value={2}>2 потока (фиксированно)</option>
              <option value={4}>Авто 2 → до 4 потоков</option>
              <option value={8}>Авто 2 → до 8 потоков (рекомендуется)</option>
              <option value={12}>Авто 2 → до 12 потоков</option>
            </select>
          </label>

          <label className="input-field">
            <span className="input-label">Формат спрайтов превью (5×5)</span>
            <select
              className="input"
              value={config.scrub_format}
              onChange={(e) =>
                patchConfig({ scrub_format: e.target.value as "jpg" | "webp" })
              }
            >
              <option value="jpg">JPEG (макс. совместимость)</option>
              <option value="webp">WebP (~35% легче)</option>
            </select>
          </label>
        </div>

        <div className="studio-checks-grid">
          <label className="studio-inline-check">
            <input
              type="checkbox"
              checked={config.pack_byterange}
              onChange={(e) =>
                patchConfig({ pack_byterange: e.target.checked })
              }
            />
            Упаковывать сегменты в #EXT-X-BYTERANGE (в 50–150× меньше файлов в S3, рекомендуется для buckets.ru)
          </label>
          <label className="studio-inline-check">
            <input
              type="checkbox"
              checked={config.generate_scrub_atlas}
              onChange={(e) =>
                patchConfig({ generate_scrub_atlas: e.target.checked })
              }
            />
            Генерировать 5×5 спрайты и thumbnails.vtt
          </label>
          <label className="studio-inline-check">
            <input
              type="checkbox"
              checked={config.generate_webvtt}
              onChange={(e) => patchConfig({ generate_webvtt: e.target.checked })}
            />
            Генерировать WebVTT копии субтитров
          </label>
          <label className="studio-inline-check">
            <input
              type="checkbox"
              checked={config.publish}
              onChange={(e) => patchConfig({ publish: e.target.checked })}
            />
            Сразу опубликовать в Общий каталог (is_public=true)
          </label>
          <label className="studio-inline-check">
            <input
              type="checkbox"
              checked={config.skip_existing_in_s3}
              onChange={(e) =>
                patchConfig({ skip_existing_in_s3: e.target.checked })
              }
            />
            Пропускать серии, уже готовые в S3
          </label>
          <label className="studio-inline-check">
            <input
              type="checkbox"
              checked={config.verify_before_commit}
              onChange={(e) =>
                patchConfig({ verify_before_commit: e.target.checked })
              }
            />
            Предпроверка S3 (HeadObject) перед commit
          </label>
          <label className="studio-inline-check">
            <input
              type="checkbox"
              checked={config.keep_local_cache}
              onChange={(e) =>
                patchConfig({ keep_local_cache: e.target.checked })
              }
            />
            Сохранять скомпилированные файлы локально после commit
          </label>
        </div>
      </section>

      {/* Storage estimate summary */}
      <section className="studio-card studio-estimate-bar">
        <div>
          <span className="hint">Серий в очереди</span>
          <strong>{enabledCount}</strong>
        </div>
        <div>
          <span className="hint">Оценка объёма в S3</span>
          <strong>~{formatBytes(estimate.totalS3Bytes)}</strong>
        </div>
        <div>
          <span className="hint">Пиковый кэш на SSD (≤ 2 серии)</span>
          <strong>~{formatBytes(estimate.peakSsdCacheBytes)}</strong>
        </div>
      </section>

      {jobError ? <div className="studio-alert studio-alert-error">{jobError}</div> : null}

      <div className="studio-footer-actions">
        <Button variant="secondary" onClick={() => setStep(3)}>
          ← К таблице серий
        </Button>
        <Button
          variant="primary"
          disabled={enabledCount === 0 || startingJob}
          onClick={() => void startCompilation()}
        >
          {startingJob ? "Запуск…" : "Запустить компиляцию и загрузку →"}
        </Button>
      </div>
    </div>
  );
}
