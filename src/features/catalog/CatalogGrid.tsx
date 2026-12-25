/**
 * Reusable Common Catalog / Library media card grid (issue #89).
 * Displays poster, quality & preview badges, «Смотреть», «В библиотеку»,
 * and optional «Убрать» / «Создать комнату» actions.
 */

import { useState } from "react";
import type { ApiId, CatalogItem } from "../../api/types";
import { createRoom } from "../../api/endpoints";
import {
  Badge,
  Button,
  EmptyState,
  ErrorState,
  PosterCard,
  Spinner,
} from "../../design/primitives";
import { ROUTES } from "../../lib/routeResolver";
import { openPlayerTarget } from "../player/playerNav";
import { catalogItemBadges, catalogItemPlayAction } from "./catalogHelpers";

function navigate(hash: string): void {
  if (window.location.hash !== hash) {
    window.location.hash = hash;
  }
}

export type CatalogGridProps = {
  items: readonly CatalogItem[];
  loading?: boolean;
  error?: string | null;
  mutatingId?: ApiId | null;
  mutateError?: string | null;
  emptyTitle?: string;
  emptyDescription?: string;
  onRetry?: () => void;
  onAddToLibrary?: (mediaId: ApiId) => void;
  onRemoveFromLibrary?: (mediaId: ApiId, libraryItemId?: ApiId | null) => void;
  /** When true, show «Убрать» instead of «В библиотеку». */
  libraryMode?: boolean;
};

export function CatalogGrid({
  items,
  loading = false,
  error = null,
  mutatingId = null,
  mutateError = null,
  emptyTitle = "Ничего не найдено",
  emptyDescription = "Попробуйте изменить запрос или фильтр.",
  onRetry,
  onAddToLibrary,
  onRemoveFromLibrary,
  libraryMode = false,
}: CatalogGridProps) {
  const [creatingRoomId, setCreatingRoomId] = useState<ApiId | null>(null);
  const [roomErrorId, setRoomErrorId] = useState<ApiId | null>(null);
  const [roomError, setRoomError] = useState<string | null>(null);

  const handlePlay = (item: CatalogItem) => {
    const action = catalogItemPlayAction(item);
    if (action.kind === "play" && action.target) {
      openPlayerTarget(action.target);
      return;
    }
    navigate(action.href);
  };

  const handleCreateRoom = (item: CatalogItem) => {
    const episodeId =
      item.first_episode_id && item.first_episode_id.includes("-")
        ? item.first_episode_id
        : null;
    const sourceId = item.source_id ?? null;
    if (!episodeId && !sourceId) {
      navigate(ROUTES.media(item.id));
      return;
    }
    setCreatingRoomId(item.id);
    setRoomErrorId(null);
    setRoomError(null);
    void (async () => {
      try {
        const room = await createRoom(
          episodeId ? { episodeId } : { sourceId },
        );
        navigate(ROUTES.room(room.code));
      } catch (cause) {
        setRoomErrorId(item.id);
        setRoomError(
          cause instanceof Error ? cause.message : "Не удалось создать комнату",
        );
      } finally {
        setCreatingRoomId(null);
      }
    })();
  };

  if (loading) {
    return <Spinner label="Загрузка каталога…" />;
  }
  if (error) {
    return (
      <ErrorState
        title="Не удалось загрузить каталог"
        description={error}
        onRetry={onRetry}
      />
    );
  }
  if (items.length === 0) {
    return <EmptyState title={emptyTitle} description={emptyDescription} />;
  }

  return (
    <div className="catalog-grid-wrap">
      {mutateError ? (
        <p className="task-error" role="alert">
          {mutateError}
        </p>
      ) : null}
      <div className="catalog-grid" role="list">
        {items.map((item) => {
          const badges = catalogItemBadges(item);
          const busy = mutatingId != null && String(mutatingId) === String(item.id);
          const action = catalogItemPlayAction(item);
          const canCreateRoom =
            item.hls_ready &&
            (Boolean(item.first_episode_id) || Boolean(item.source_id)) &&
            item.available_episode_count <= 1;
          return (
            <article
              key={String(item.id)}
              className="catalog-card"
              role="listitem"
            >
              <PosterCard
                title={item.title}
                subtitle={
                  item.year != null && item.year > 0 ? String(item.year) : undefined
                }
                posterUrl={item.poster_url}
                rating={item.rating_kp}
                href={ROUTES.media(item.id)}
              />
              {badges.length > 0 ? (
                <div className="catalog-card-badges">
                  {badges.map((b, idx) => (
                    <Badge key={`${b.label}-${idx}`} tone={b.tone}>
                      {b.label}
                    </Badge>
                  ))}
                </div>
              ) : null}
              <div className="catalog-card-actions">
                {action.kind === "play" ? (
                  <Button
                    variant="primary"
                    size="sm"
                    onClick={() => handlePlay(item)}
                  >
                    Смотреть
                  </Button>
                ) : (
                  <a
                    className="btn btn-primary btn-sm"
                    href={ROUTES.media(item.id)}
                  >
                    {item.hls_ready && item.available_episode_count > 1
                      ? "Выбрать серию"
                      : "Открыть"}
                  </a>
                )}

                {libraryMode && onRemoveFromLibrary ? (
                  <Button
                    variant="ghost"
                    size="sm"
                    disabled={busy}
                    onClick={() =>
                      onRemoveFromLibrary(item.id, item.library_item_id)
                    }
                  >
                    {busy ? "Удаление…" : "Убрать"}
                  </Button>
                ) : item.in_library ? (
                  <Badge tone="accent">В библиотеке</Badge>
                ) : onAddToLibrary ? (
                  <Button
                    variant="secondary"
                    size="sm"
                    disabled={busy}
                    onClick={() => onAddToLibrary(item.id)}
                  >
                    {busy ? "Добавляем…" : "В библиотеку"}
                  </Button>
                ) : null}

                {canCreateRoom ? (
                  <Button
                    variant="ghost"
                    size="sm"
                    disabled={creatingRoomId != null && String(creatingRoomId) === String(item.id)}
                    onClick={() => handleCreateRoom(item)}
                  >
                    {creatingRoomId != null && String(creatingRoomId) === String(item.id)
                      ? "Создание…"
                      : "Вместе"}
                  </Button>
                ) : null}
              </div>
              {roomErrorId != null && String(roomErrorId) === String(item.id) && roomError ? (
                <p className="task-error" role="alert">
                  {roomError}
                </p>
              ) : null}
            </article>
          );
        })}
      </div>
    </div>
  );
}
