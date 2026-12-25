import { useCallback, useEffect, useState } from "react";
import {
  deleteAdminMediaAsset,
  listAdminMedia,
  listAdminMediaAssets,
  patchAdminMedia,
  type AdminHlsAssetSummary,
  type AdminMediaAssetsResponse,
  type AdminMediaItem,
} from "../../../api/admin";
import { Badge, Button, EmptyState, ErrorState, Input, Spinner } from "../../../design/primitives";
import { formatBytes } from "../../../lib/format";
import { ROUTES } from "../../../lib/routeResolver";

export function CatalogManagerPanel() {
  const [items, setItems] = useState<AdminMediaItem[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [busyId, setBusyId] = useState<string | null>(null);
  const [expandedMediaId, setExpandedMediaId] = useState<string | null>(null);
  const [assetsMap, setAssetsMap] = useState<Record<string, AdminMediaAssetsResponse>>({});
  const [assetsLoading, setAssetsLoading] = useState<string | null>(null);

  const loadList = useCallback(async (q: string) => {
    setLoading(true);
    setError(null);
    try {
      const data = await listAdminMedia({ q: q || undefined, limit: 50 });
      setItems(data);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void loadList("");
  }, [loadList]);

  const togglePublic = async (item: AdminMediaItem) => {
    setBusyId(item.id);
    setError(null);
    try {
      const updated = await patchAdminMedia(item.id, {
        is_public: !item.is_public,
      });
      setItems((prev) =>
        prev.map((m) => (m.id === item.id ? { ...m, is_public: updated.is_public } : m)),
      );
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyId(null);
    }
  };

  const loadAssets = async (mediaId: string) => {
    if (expandedMediaId === mediaId) {
      setExpandedMediaId(null);
      return;
    }
    setExpandedMediaId(mediaId);
    setAssetsLoading(mediaId);
    setError(null);
    try {
      const data = await listAdminMediaAssets(mediaId);
      setAssetsMap((prev) => ({ ...prev, [mediaId]: data }));
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setAssetsLoading(null);
    }
  };

  const handleDeleteAsset = async (mediaId: string, asset: AdminHlsAssetSummary) => {
    const confirmed = window.confirm(
      `Удалить HLS-релиз ${asset.quality || asset.id} для S${asset.season}E${asset.episode}?`,
    );
    if (!confirmed) return;
    setBusyId(asset.id);
    setError(null);
    try {
      try {
        await deleteAdminMediaAsset(mediaId, asset.id);
      } catch (firstErr) {
        // Backend returns 409 Conflict when deleting the last active release for an episode
        // unless `force=true` is explicitly passed (`routers/admin_uploads.py:493-499`).
        const status =
          firstErr && typeof firstErr === "object" && "status" in firstErr
            ? Number((firstErr as { status: unknown }).status)
            : 0;
        if (status === 409) {
          const forceConfirmed = window.confirm(
            "Это единственный активный HLS-релиз для этой серии. Удалить принудительно?",
          );
          if (!forceConfirmed) return;
          await deleteAdminMediaAsset(mediaId, asset.id, { force: true });
        } else {
          throw firstErr;
        }
      }
      const fresh = await listAdminMediaAssets(mediaId);
      setAssetsMap((prev) => ({ ...prev, [mediaId]: fresh }));
      await loadList(query);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyId(null);
    }
  };

  return (
    <div className="studio-step">
      <section className="studio-card">
        <div className="studio-card-head">
          <div>
            <h3>Управление каталогом</h3>
            <p className="hint">
              Переключатель публикации в Общем каталоге, просмотр активных HLS-ассетов и удаление релизов.
            </p>
          </div>
          <div className="studio-search-row">
            <Input
              placeholder="Фильтр по названию…"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") void loadList(query);
              }}
            />
            <Button variant="secondary" onClick={() => void loadList(query)}>
              Найти
            </Button>
          </div>
        </div>

        {error ? (
          <ErrorState
            title="Ошибка запроса"
            description={error}
            onRetry={() => void loadList(query)}
          />
        ) : null}

        {loading ? (
          <Spinner label="Загрузка каталога…" />
        ) : items.length === 0 ? (
          <EmptyState
            title="Каталог пуст"
            description="Здесь появятся карточки MediaItem после добавления или первой заливки через Студию."
          />
        ) : (
          <div className="studio-table-wrap">
            <table className="studio-table">
              <thead>
                <tr>
                  <th>Тайтл</th>
                  <th>Тип / Год</th>
                  <th>Серии / Ассеты</th>
                  <th>Объём S3</th>
                  <th>Видимость</th>
                  <th>Действия</th>
                </tr>
              </thead>
              <tbody>
                {items.map((item) => {
                  const expanded = expandedMediaId === item.id;
                  const detail = assetsMap[item.id];
                  return (
                    <CatalogMediaRow
                      key={item.id}
                      item={item}
                      expanded={expanded}
                      assetsLoading={assetsLoading === item.id}
                      assetsDetail={detail}
                      busy={busyId === item.id}
                      busyId={busyId}
                      onToggleExpand={() => void loadAssets(item.id)}
                      onTogglePublic={() => void togglePublic(item)}
                      onDeleteAsset={(asset) => void handleDeleteAsset(item.id, asset)}
                    />
                  );
                })}
              </tbody>
            </table>
          </div>
        )}
      </section>
    </div>
  );
}

function CatalogMediaRow({
  item,
  expanded,
  assetsLoading,
  assetsDetail,
  busy,
  busyId,
  onToggleExpand,
  onTogglePublic,
  onDeleteAsset,
}: {
  item: AdminMediaItem;
  expanded: boolean;
  assetsLoading: boolean;
  assetsDetail: AdminMediaAssetsResponse | undefined;
  busy: boolean;
  busyId: string | null;
  onToggleExpand: () => void;
  onTogglePublic: () => void;
  onDeleteAsset: (asset: AdminHlsAssetSummary) => void;
}) {
  return (
    <>
      <tr>
        <td>
          <strong>{item.title}</strong>
          {item.qualities.length > 0 ? (
            <div className="studio-badges" style={{ marginTop: 4 }}>
              {item.qualities.map((q) => (
                <Badge key={q} tone="accent">
                  {q}
                </Badge>
              ))}
            </div>
          ) : null}
          <div className="hint">
            <code>{item.id}</code>
          </div>
        </td>
        <td>
          {item.kp_type} · {item.year ?? "—"}
        </td>
        <td>
          {item.episodes_count} сер. / {item.assets_count} ассетов
        </td>
        <td>{formatBytes(item.total_size_bytes)}</td>
        <td>
          <Button
            variant={item.is_public ? "primary" : "secondary"}
            size="sm"
            disabled={busy}
            onClick={onTogglePublic}
          >
            {item.is_public ? "В Общем каталоге" : "Скрыт"}
          </Button>
        </td>
        <td>
          <div className="studio-inline-actions">
            <Button variant="ghost" size="sm" onClick={onToggleExpand}>
              {expanded ? "Скрыть релизы" : "Релизы"}
            </Button>
            <a className="btn btn-ghost btn-sm" href={ROUTES.media(item.id)}>
              Открыть
            </a>
          </div>
        </td>
      </tr>

      {expanded ? (
        <tr className="studio-expanded-row">
          <td colSpan={6}>
            <div className="studio-expanded-body">
              {assetsLoading ? (
                <Spinner label="Загрузка списка ассетов…" />
              ) : !assetsDetail || assetsDetail.episodes.length === 0 ? (
                <p className="hint">У этого тайтла пока нет эпизодов и HLS-ассетов.</p>
              ) : (
                <div className="studio-assets-list">
                  {assetsDetail.episodes.map((ep) => (
                    <div key={ep.id} className="studio-asset-ep-group">
                      <strong>
                        {ep.season === 0 && ep.episode === 0
                          ? "Фильм"
                          : `S${String(ep.season).padStart(2, "0")}E${String(ep.episode).padStart(2, "0")}`}
                        {ep.title ? ` — ${ep.title}` : ""}
                      </strong>
                      {ep.assets.length === 0 ? (
                        <span className="hint"> Нет HLS-ассетов</span>
                      ) : (
                        ep.assets.map((a) => (
                          <div key={a.id} className="studio-asset-row">
                            <div>
                              <Badge tone={a.status === "ready" ? "accent" : a.status === "failed" ? "danger" : "neutral"}>
                                {a.status}
                              </Badge>{" "}
                              <strong>{a.quality || "—"}</strong> · {a.source} ·{" "}
                              {a.container_format} · {formatBytes(a.total_size_bytes)}
                              {a.variants.length > 0 ? ` · [${a.variants.join(", ")}]` : ""}
                              {a.error ? ` · ошибка: ${a.error}` : ""}
                            </div>
                            <div className="studio-inline-actions">
                              {a.status === "ready" ? (
                                <a
                                  className="btn btn-ghost btn-sm"
                                  href={`#/player/episode/${ep.id}`}
                                >
                                  Смотреть
                                </a>
                              ) : null}
                              <Button
                                variant="danger"
                                size="sm"
                                disabled={busyId === a.id}
                                onClick={() => onDeleteAsset(a)}
                              >
                                Удалить
                              </Button>
                            </div>
                          </div>
                        ))
                      )}
                    </div>
                  ))}
                </div>
              )}
            </div>
          </td>
        </tr>
      ) : null}
    </>
  );
}
