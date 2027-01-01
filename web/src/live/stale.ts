// Marking queries stale after a live event, so that none keeps an answer
// from before the change (#286, #410).
//
// A query already fetching when an event makes it stale may have read
// before the change the event is about. TanStack Query's `invalidateQueries`
// either cancels that fetch and starts again (`cancelRefetch`, its default,
// for a query with data) or joins it (a query on its first fetch). Neither
// will do: cancelling starves a slow query while events keep coming, since
// each one restarts it and none lands (#410), and joining keeps an answer
// that may be from before the change (#286). So a fetch in flight is never
// cancelled, and its query is fetched once more as soon as that answer is
// in: at most one fetch more per burst of events.
//
// A save's answer goes into the cache with `keepAnswer`, for the same reason
// (#1463).

import type { InvalidateQueryFilters, Query, QueryClient, QueryKey } from "@tanstack/react-query";

/** Queries that were fetching when an event made them stale. */
const again = new WeakSet<Query>();
const watched = new WeakSet<QueryClient>();

/** Invalidate the queries `filters` picks (every query without), without cancelling a fetch in flight. */
export function markStale(queryClient: QueryClient, filters: InvalidateQueryFilters = {}) {
  watch(queryClient);
  for (const query of queryClient.getQueryCache().findAll(filters)) {
    if (query.state.fetchStatus === "fetching") again.add(query);
  }
  void queryClient.invalidateQueries(filters, { cancelRefetch: false });
}

/**
 * Put what a save answered in the cache, as the query `queryKey` has it.
 *
 * A fetch of it still on its way may have read before the save, and would
 * put back what was there: it's started again. (Events don't cancel, see
 * above; one save does it once.) And someone else's later save may have been
 * fetched before this answer came: that one stays.
 */
export function keepAnswer<T>(queryClient: QueryClient, queryKey: QueryKey, answer: T) {
  queryClient.setQueryData<T>(queryKey, (now) => (now !== undefined && isNewer(now, answer) ? now : answer));
  const query = queryClient.getQueryCache().find({ queryKey, exact: true });
  // The fetch started here begins after whatever event asked for another.
  if (query) again.delete(query);
  void queryClient.refetchQueries({ queryKey, exact: true, fetchStatus: "fetching" });
}

/** Whether `a` is the same object as `b` at a later revision (`lib/revision.ts`). */
function isNewer(a: unknown, b: unknown): boolean {
  const [x, y] = [a, b] as { id?: unknown; revision?: unknown }[];
  return (
    x.id !== undefined &&
    x.id === y.id &&
    typeof x.revision === "number" &&
    typeof y.revision === "number" &&
    x.revision > y.revision
  );
}

function watch(queryClient: QueryClient) {
  if (watched.has(queryClient)) return;
  watched.add(queryClient);
  queryClient.getQueryCache().subscribe((event) => {
    if (event.type !== "updated") return;
    // A failed fetch is retried, or shows its error, as any other.
    if (event.action.type === "error") again.delete(event.query);
    if (event.action.type !== "success") return;
    // Data put in the cache while the fetch is still on its way (a save's
    // answer, a job's progress): it's that fetch's answer that counts, which
    // would otherwise land after it and stay (#1463).
    if (event.query.state.fetchStatus !== "idle") return;
    if (!again.delete(event.query)) return;
    // Once the fetch has settled: inside its success, a refetch would join it.
    const { queryKey } = event.query;
    // A fetch started since began after the event, so joining it will do.
    setTimeout(() => void queryClient.invalidateQueries({ queryKey, exact: true }, { cancelRefetch: false }), 0);
  });
}
