/**
 * Media detail view (M4 + M5 + issue #89 Common Catalog):
 * poster, metadata, KP rating, HLS/episode play & watch-party actions,
 * torrent releases, reviews + review form.
 */

import { useCallback, useEffect, useMemo, useState } from "react";
import { createRoom, fetchMediaEpisodes, fetchPlayback } from "../../api/endpoints";
import type { PlaybackEpisode } from "../../api/playback";
import type { ApiId, MediaDetail, ReviewResponse } from "../../api/types";
import {
  Badge,
  Button,
  EmptyState,
  ErrorState,
  PosterCard,
  RatingStars,
  Spinner,
} from "../../design/primitives";
import {
  formatEpisodePickerLabel,
  groupEpisodesBySeason,
  mediaEpisodesToCatalog,
} from "../player/episodeHelpers";
import { openPlayerTarget } from "../player/playerNav";
import { ReleaseList, useMediaReleases } from "../releases";
import { ReviewForm, ReviewList } from "../reviews";
import { useMediaDetail } from "./useMediaDetail";

function navigate(hash: string): void {
  if (window.location.hash !== hash) {
    window.location.hash = hash;
  }
}

function formatUpdatedAt(iso: string): string {
  if (!iso) return "—";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleDateString("ru-RU");
}

function MediaOverview({ detail }: { detail: MediaDetail }) {
  return (
    <div className="media-detail">
      <div className="media-poster-col">
        <PosterCard
          title={detail.title}
          posterUrl={detail.poster_url}
          rating={detail.rating_kp}
        />
      </div>
      <div className="media-info-col">
        <h2 className="media-title">{detail.title}</h2>
        {detail.original_title && detail.original_title !== detail.title ? (
          <p className="media-original-title">{detail.original_title}</p>
        ) : null}

        <p className="media-meta">
          {detail.year != null && detail.year > 0 ? <span>{detail.year}</span> : null}
          {detail.year != null && detail.year > 0 && detail.genres.length > 0 ? <span aria-hidden="true"> · </span> : null}
          {detail.genres.length > 0 ? <span>{detail.genres.join(", ")}</span> : null}
        </p>

        <div className="media-rating">
          <RatingStars value={detail.rating_kp} />
          <span className="media-rating-text">
            {detail.rating_kp != null
              ? `Кинопоиск: ${detail.rating_kp}`
              : "Нет оценки Кинопоиска"}
          </span>
        </div>

        {detail.overview ? (
          <p className="media-overview">{detail.overview}</p>
        ) : (
          <p className="hint">Описание отсутствует.</p>
        )}

        <p className="hint">Обновлено: {formatUpdatedAt(detail.updated_at)}</p>
      </div>
    </div>
  );
}

export function MediaDetailPanel({
  mediaId,
  currentUserId,
}: {
  mediaId: string;
  currentUserId?: ApiId | null;
}) {
  const {
    detail,
    reviews,
    status,
    reviewsStatus,
    error,
    reviewsError,
    refresh,
  } = useMediaDetail(mediaId);

  const releasesState = useMediaReleases(mediaId);

  const [episodes, setEpisodes] = useState<PlaybackEpisode[]>([]);
  const [playbackReady, setPlaybackReady] = useState<{
    ready: boolean;
    hls: boolean;
    quality: string | null;
    hasPreview: boolean;
    episodeId: string | null;
    sourceId: string | null;
    videoUrl: string | null;
    legacyFileId: ApiId | null;
  } | null>(null);
  const [creatingRoom, setCreatingRoom] = useState(false);
  const [roomError, setRoomError] = useState<string | null>(null);

  // Best-effort HLS/episode readiness lookup for Common Catalog & watch-parties.
  useEffect(() => {
    const controller = new AbortController();
    let cancelled = false;
    void (async () => {
      const [epRes, pbRes] = await Promise.allSettled([
        fetchMediaEpisodes(mediaId, { signal: controller.signal }),
        fetchPlayback(mediaId, { signal: controller.signal }),
      ]);
      if (cancelled || controller.signal.aborted) return;
      if (epRes.status === "fulfilled") {
        const catalog = mediaEpisodesToCatalog(epRes.value);
        const list = catalog?.groups?.flatMap((g) => g.episodes) ?? catalog?.files ?? [];
        setEpisodes(list);
      } else {
        setEpisodes([]);
      }
      if (pbRes.status === "fulfilled" && pbRes.value) {
        const pb = pbRes.value;
        const isHls = Boolean(pb.hls?.master_url);
        const ready = isHls || Boolean(pb.video.url) || Boolean(pb.stream?.complete);
        const bestVariant = pb.hls?.variants?.slice().sort((a, b) => b.height - a.height)[0];
        setPlaybackReady({
          ready,
          hls: isHls,
          quality: bestVariant?.label ?? null,
          hasPreview: Boolean(pb.scrub_preview?.atlases?.length),
          episodeId: pb.episode_id ?? null,
          sourceId: pb.source_id ?? pb.asset_id ?? pb.hls?.asset_id ?? null,
          videoUrl: pb.video.url ?? null,
          legacyFileId: pb.file_id || null,
        });
      } else {
        setPlaybackReady(null);
      }
    })();
    return () => {
      cancelled = true;
      controller.abort();
    };
  }, [mediaId]);

  const seasonGroups = useMemo(() => groupEpisodesBySeason(episodes), [episodes]);

  const handlePlayEpisode = useCallback(
    (episode: PlaybackEpisode) => {
      if (!episode.has_primary_video) return;
      openPlayerTarget({
        mediaId,
        episodeId: String(episode.id),
        season: episode.season,
        episode: episode.episode,
      });
    },
    [mediaId],
  );

  const handleCreateRoomForEpisode = useCallback(
    (episode: PlaybackEpisode) => {
      if (!episode.has_primary_video) return;
      setCreatingRoom(true);
      setRoomError(null);
      void (async () => {
        try {
          const room = await createRoom({ episodeId: String(episode.id) });
          navigate(`#/room/${room.code}`);
        } catch (cause) {
          setRoomError(
            cause instanceof Error ? cause.message : "Не удалось создать комнату",
          );
        } finally {
          setCreatingRoom(false);
        }
      })();
    },
    [],
  );

  const handlePlayPrimary = useCallback(() => {
    if (!playbackReady?.ready) return;
    const firstEp = episodes.find((ep) => ep.has_primary_video);
    if (playbackReady.episodeId || firstEp) {
      openPlayerTarget({
        mediaId,
        episodeId: playbackReady.episodeId ?? String(firstEp!.id),
        season: firstEp?.season ?? null,
        episode: firstEp?.episode ?? null,
      });
      return;
    }
    if (playbackReady.sourceId) {
      openPlayerTarget({
        mediaId,
        sourceId: playbackReady.sourceId,
        legacyFileId: playbackReady.videoUrl ? null : playbackReady.legacyFileId,
      });
    }
  }, [episodes, mediaId, playbackReady]);

  const handleCreatePrimaryRoom = useCallback(() => {
    if (!playbackReady?.ready) return;
    const firstEp = episodes.find((ep) => ep.has_primary_video);
    const episodeId = playbackReady.episodeId ?? (firstEp ? String(firstEp.id) : null);
    const legacyFileId =
      !episodeId && playbackReady.videoUrl ? playbackReady.legacyFileId : null;
    if (!episodeId && (legacyFileId == null || legacyFileId === "")) {
      navigate(`#/media/${mediaId}`);
      return;
    }
    setCreatingRoom(true);
    setRoomError(null);
    void (async () => {
      try {
        const room = await createRoom(episodeId ? { episodeId } : legacyFileId!);
        navigate(`#/room/${room.code}`);
      } catch (cause) {
        setRoomError(
          cause instanceof Error ? cause.message : "Не удалось создать комнату",
        );
      } finally {
        setCreatingRoom(false);
      }
    })();
  }, [episodes, mediaId, playbackReady]);

  const handleSubmitted = (_review: ReviewResponse) => {
    refresh();
  };

  if (status === "loading") {
    return <Spinner label="Загрузка фильма…" />;
  }

  if (status === "error") {
    return (
      <ErrorState
        title="Не удалось загрузить фильм"
        description={error ?? "Проверьте подключение к интернету и повторите попытку."}
        onRetry={refresh}
      />
    );
  }

  if (!detail) {
    return (
      <EmptyState
        title="Данные о фильме не найдены"
        description="Попробуйте обновить страницу или вернуться на главную."
      />
    );
  }

  return (
    <div className="media-panel">
      <MediaOverview detail={detail} />

      {playbackReady?.ready ? (
        <section className="media-watch-bar" aria-label="Воспроизведение">
          <div className="media-watch-badges">
            <Badge tone="accent">{playbackReady.hls ? "HLS готов" : "Готово"}</Badge>
            {playbackReady.quality ? (
              <Badge tone="accent">{playbackReady.quality}</Badge>
            ) : null}
            {playbackReady.hasPreview ? <Badge tone="accent">Превью</Badge> : null}
          </div>
          <div className="media-watch-actions">
            <Button variant="primary" onClick={handlePlayPrimary}>
              Смотреть
            </Button>
            <Button
              variant="secondary"
              disabled={creatingRoom}
              onClick={handleCreatePrimaryRoom}
            >
              {creatingRoom ? "Создание…" : "Создать комнату"}
            </Button>
          </div>
          {roomError ? (
            <p className="task-error" role="alert">
              {roomError}
            </p>
          ) : null}
        </section>
      ) : null}

      {seasonGroups.length > 0 ? (
        <section className="media-episodes" aria-label="Серии">
          <h3>Серии</h3>
          {seasonGroups.map((group) => (
            <div key={group.season} className="media-episodes-season">
              {group.season > 0 ? (
                <h4 className="media-episodes-season-title">
                  {`Сезон ${group.season}`}
                </h4>
              ) : null}
              <ul className="media-episodes-list">
                {group.episodes.map((ep) => (
                  <li key={String(ep.id)} className="media-episode-row">
                    <span className="media-episode-label">
                      {formatEpisodePickerLabel(ep)}
                    </span>
                    <div className="media-episode-actions">
                      <Button
                        variant="primary"
                        size="sm"
                        disabled={!ep.has_primary_video}
                        onClick={() => handlePlayEpisode(ep)}
                      >
                        Смотреть
                      </Button>
                      <Button
                        variant="secondary"
                        size="sm"
                        disabled={!ep.has_primary_video || creatingRoom}
                        onClick={() => handleCreateRoomForEpisode(ep)}
                      >
                        Комната
                      </Button>
                    </div>
                  </li>
                ))}
              </ul>
            </div>
          ))}
          {roomError && !playbackReady?.ready ? (
            <p className="task-error" role="alert">
              {roomError}
            </p>
          ) : null}
        </section>
      ) : null}

      <section className="media-releases" aria-label="Релизы">
        <h3>Релизы</h3>
        <ReleaseList
          releases={releasesState.releases}
          loading={releasesState.status === "loading"}
          error={releasesState.status === "error" ? releasesState.error : null}
          refreshing={releasesState.refreshing}
          onRetry={releasesState.reload}
          onRefresh={releasesState.refreshFromTrackers}
        />
      </section>

      <section className="media-reviews" aria-label="Отзывы">
        <h3>Отзывы</h3>
        <ReviewList
          reviews={reviews}
          loading={reviewsStatus === "loading"}
          error={reviewsStatus === "error" ? reviewsError : null}
          onRetry={refresh}
          detail={detail}
          currentUserId={currentUserId}
        />
      </section>

      <ReviewForm
        mediaId={detail.id}
        detail={detail}
        reviews={reviews}
        currentUserId={currentUserId}
        onSubmitted={handleSubmitted}
      />
    </div>
  );
}
