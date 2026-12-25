/**
 * Common Catalog & Library shelf hook (issue #89).
 * Wraps `GET /api/catalog`, `POST /api/library/{media_id}`, and
 * `DELETE /api/library/{library_item_id}` with unmount-safe state updates.
 */

import { useCallback, useEffect, useState } from "react";
import {
  addToLibrary,
  deleteLibraryItem,
  fetchCatalog,
} from "../../api/endpoints";
import type { ApiId, CatalogItem, CatalogScope } from "../../api/types";

export type CatalogStatus = "loading" | "ready" | "error";

export type UseCatalogOptions = {
  scope?: CatalogScope;
  query?: string;
  kpType?: string;
  sort?: string;
  limit?: number;
};

export type UseCatalogState = {
  items: CatalogItem[];
  status: CatalogStatus;
  error: string | null;
  mutatingId: ApiId | null;
  mutateError: string | null;
  refresh: () => void;
  addToMyLibrary: (mediaId: ApiId) => Promise<boolean>;
  removeFromMyLibrary: (mediaId: ApiId, libraryItemId?: ApiId | null) => Promise<boolean>;
};

export function useCatalog(options: UseCatalogOptions = {}): UseCatalogState {
  const scope = options.scope ?? "public";
  const query = options.query ?? "";
  const kpType = options.kpType ?? "all";
  const sort = options.sort;
  const limit = options.limit ?? 60;

  const [items, setItems] = useState<CatalogItem[]>([]);
  const [status, setStatus] = useState<CatalogStatus>("loading");
  const [error, setError] = useState<string | null>(null);
  const [mutatingId, setMutatingId] = useState<ApiId | null>(null);
  const [mutateError, setMutateError] = useState<string | null>(null);
  const [reloadToken, setReloadToken] = useState(0);

  const refresh = useCallback(() => {
    setReloadToken((token) => token + 1);
  }, []);

  useEffect(() => {
    const controller = new AbortController();
    let cancelled = false;
    setStatus("loading");
    setError(null);

    void (async () => {
      try {
        const list = await fetchCatalog({
          scope,
          q: query,
          kpType,
          sort,
          limit,
          signal: controller.signal,
        });
        if (cancelled || controller.signal.aborted) return;
        setItems(list);
        setStatus("ready");
      } catch (cause) {
        if (cancelled || controller.signal.aborted) return;
        setStatus("error");
        setError(
          cause instanceof Error ? cause.message : "Не удалось загрузить каталог",
        );
      }
    })();

    return () => {
      cancelled = true;
      controller.abort();
    };
  }, [scope, query, kpType, sort, limit, reloadToken]);

  const addToMyLibrary = useCallback(async (mediaId: ApiId): Promise<boolean> => {
    setMutatingId(mediaId);
    setMutateError(null);
    try {
      const added = await addToLibrary(mediaId);
      setItems((prev) =>
        prev.map((item) =>
          String(item.id) === String(mediaId)
            ? {
                ...item,
                in_library: true,
                library_item_id: added.library_item_id ?? item.library_item_id ?? null,
              }
            : item,
        ),
      );
      return true;
    } catch (cause) {
      setMutateError(
        cause instanceof Error
          ? cause.message
          : "Не удалось добавить в библиотеку",
      );
      return false;
    } finally {
      setMutatingId(null);
    }
  }, []);

  const removeFromMyLibrary = useCallback(
    async (mediaId: ApiId, libraryItemId?: ApiId | null): Promise<boolean> => {
      const target = libraryItemId ?? mediaId;
      setMutatingId(mediaId);
      setMutateError(null);
      try {
        await deleteLibraryItem(target, { deleteFiles: false });
        if (scope === "my_library") {
          setItems((prev) => prev.filter((item) => String(item.id) !== String(mediaId)));
        } else {
          setItems((prev) =>
            prev.map((item) =>
              String(item.id) === String(mediaId)
                ? { ...item, in_library: false, library_item_id: null }
                : item,
            ),
          );
        }
        return true;
      } catch (cause) {
        setMutateError(
          cause instanceof Error
            ? cause.message
            : "Не удалось убрать из библиотеки",
        );
        return false;
      } finally {
        setMutatingId(null);
      }
    },
    [scope],
  );

  return {
    items,
    status,
    error,
    mutatingId,
    mutateError,
    refresh,
    addToMyLibrary,
    removeFromMyLibrary,
  };
}
