import { Screen } from "../design/slots";
import { Button } from "../design/primitives";
import {
  HistoryList,
  useHistoryList,
} from "../features/history";

/**
 * History screen (M9 + issue #89): continue-watching list from `GET /api/history`.
 * Titles are built directly from `/api/history` (`media.title`, `season`/`episode`,
 * `file.path`) without requiring `GET /api/library`.
 */
export function HistoryScreen() {
  const { items, status, error, refresh } = useHistoryList();

  return (
    <Screen title="История">
      <p className="lede">Недавно просмотренное.</p>
      <div>
        <Button variant="ghost" size="sm" onClick={refresh}>
          Обновить
        </Button>
      </div>
      <HistoryList
        items={items}
        loading={status === "loading"}
        error={status === "error" ? error : null}
        onRetry={refresh}
      />
    </Screen>
  );
}
