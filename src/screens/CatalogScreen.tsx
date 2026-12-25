/**
 * Common Catalog screen («Каталог», `#/catalog`, issue #89).
 *
 * Displays public HLS titles from `GET /api/catalog?scope=public` with search,
 * `kp_type` filters, quality/preview badges, «Смотреть», and «В библиотеку»
 * (`POST /api/library/{media_id}`, 0 personal S3 quota).
 */

import { useEffect, useState } from "react";
import { Input } from "../design/primitives";
import { Screen } from "../design/slots";
import {
  CatalogGrid,
  filterCatalogItems,
  KP_TYPE_FILTERS,
  useCatalog,
} from "../features/catalog";

const SEARCH_DEBOUNCE_MS = 250;

export function CatalogScreen() {
  const [queryInput, setQueryInput] = useState("");
  const [debouncedQuery, setDebouncedQuery] = useState("");
  const [kpType, setKpType] = useState("all");

  useEffect(() => {
    const timer = setTimeout(() => {
      setDebouncedQuery(queryInput.trim());
    }, SEARCH_DEBOUNCE_MS);
    return () => clearTimeout(timer);
  }, [queryInput]);

  const catalog = useCatalog({
    scope: "public",
    query: debouncedQuery,
    kpType,
  });

  const visibleItems = filterCatalogItems(catalog.items, {
    query: queryInput,
    kpType,
  });

  return (
    <Screen title="Каталог">
      <p className="lede">
        Общая подборка фильмов и сериалов в HLS — доступна сразу без расхода личной квоты.
      </p>

      <div className="catalog-toolbar">
        <div className="catalog-search">
          <Input
            type="search"
            placeholder="Поиск по каталогу…"
            value={queryInput}
            onChange={(event) => setQueryInput(event.target.value)}
            aria-label="Поиск по каталогу"
          />
        </div>
        <div className="library-filters" role="tablist" aria-label="Тип контента">
          {KP_TYPE_FILTERS.map((item) => {
            const selected = kpType === item.value;
            return (
              <button
                key={item.value}
                type="button"
                role="tab"
                aria-selected={selected}
                className={`btn btn-sm ${selected ? "btn-primary" : "btn-ghost"}`}
                onClick={() => setKpType(item.value)}
              >
                {item.label}
              </button>
            );
          })}
        </div>
      </div>

      <CatalogGrid
        items={visibleItems}
        loading={catalog.status === "loading"}
        error={catalog.status === "error" ? catalog.error : null}
        mutatingId={catalog.mutatingId}
        mutateError={catalog.mutateError}
        emptyTitle={queryInput ? "Ничего не найдено" : "Каталог пока пуст"}
        emptyDescription={
          queryInput
            ? "Попробуйте изменить поисковый запрос или сбросить фильтр."
            : "Опубликованные HLS-релизы появятся здесь."
        }
        onRetry={catalog.refresh}
        onAddToLibrary={(mediaId) => void catalog.addToMyLibrary(mediaId)}
      />
    </Screen>
  );
}
