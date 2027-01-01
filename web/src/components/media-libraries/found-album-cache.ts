// What an action on Found albums does to the cache, at once (#582).
//
// Each action's server publishes `found_album_changed`, which refetches the
// lists, but the album must not wait for that: a list already fetching when
// the event comes is fetched once more only when that answer is in
// (`markStale`), so on a slow list the row stayed for up to two fetches, and
// the lists keep their previous page meanwhile. So an action's own success
// cancels the library's lists' fetches in flight, patches every cached list
// (the row leaves a list of the state it left, or is replaced; the tabs'
// counts follow), and then marks them stale as the event would, for the
// server's own word.

import type { QueryClient } from "@tanstack/react-query";

import type { FoundAlbum, FoundAlbumDetail, FoundAlbumPage, FoundAlbumState, ListFoundAlbumsData } from "@/client";
import { getFoundAlbumQueryKey } from "@/client/@tanstack/react-query.gen";
import { invalidations, on } from "@/live/invalidations";
import { markStale } from "@/live/stale";

type ListKey = [Pick<ListFoundAlbumsData, "path" | "query">];

/** How one album changed: what it was, and what the server says it is now. */
export type AlbumChange = {
  id: number;
  media_library_id: number;
  /** Its state before, when known. */
  from?: FoundAlbumState;
  /** Its state now. */
  to: FoundAlbumState;
  /** The album as the server answered, to show in its place. */
  album?: FoundAlbum;
  /** A patch for its row, when the server didn't answer with it. */
  patch?: Partial<FoundAlbum>;
};

/** Apply `changes` to every cached list and album, then refetch them. */
export async function foundAlbumsChanged(queryClient: QueryClient, changes: AlbumChange[]) {
  // A list fetching now may have read before the change, and would put the
  // row back when it lands: it is fetched again below anyway. (Events don't
  // cancel, which would starve a slow list while they keep coming, #410; one
  // action does it once.)
  const libraries = [...new Set(changes.map((c) => c.media_library_id))];
  await Promise.all(libraries.map((id) => queryClient.cancelQueries({ queryKey: on("listFoundAlbums", id) })));
  for (const change of changes) {
    for (const query of queryClient.getQueryCache().findAll({ queryKey: on("listFoundAlbums", change.media_library_id) })) {
      const page = query.state.data as FoundAlbumPage | undefined;
      if (!page) continue;
      const patched = patchPage(page, change, (query.queryKey as ListKey)[0].query);
      if (patched !== page) queryClient.setQueryData(query.queryKey, patched);
    }
    // The Sheet's album has its files too, which the answer hasn't.
    const now = change.album ?? change.patch;
    if (now) {
      queryClient.setQueryData<FoundAlbumDetail>(getFoundAlbumQueryKey({ path: { id: change.id } }), (detail) =>
        detail ? { ...detail, ...now, state: change.to } : detail,
      );
    }
  }
  // Then as the live event would: the server's word, whatever the event does.
  for (const change of changes) {
    const stale = invalidations.found_album_changed(
      { type: "found_album_changed", found_album_id: change.id, media_library_id: change.media_library_id },
      queryClient,
    );
    if (stale === "all") markStale(queryClient);
    else for (const queryKey of stale) markStale(queryClient, { queryKey });
  }
}

function patchPage(page: FoundAlbumPage, change: AlbumChange, query: ListKey[0]["query"]): FoundAlbumPage {
  const at = page.found_albums.findIndex((a) => a.id === change.id);
  const state = query?.state;
  // A list of every state, or of the state it is in now: it stays, as it is now.
  if (state === undefined || state === change.to) {
    if (at >= 0) {
      const row = change.album ?? { ...page.found_albums[at], ...change.patch, state: change.to };
      const found_albums = page.found_albums.slice();
      found_albums[at] = row;
      return { ...page, found_albums };
    }
    // Not on this page. A count of this state alone gains it; one with a
    // filter waits for the refetch, since it may not match.
    if (state !== undefined && change.from !== undefined && change.from !== change.to && unfiltered(query)) {
      return { ...page, total: page.total + 1 };
    }
    return page;
  }
  // A list of another state: it leaves, if it was here.
  if (at >= 0) {
    return { ...page, found_albums: page.found_albums.filter((a) => a.id !== change.id), total: Math.max(0, page.total - 1) };
  }
  if (state === change.from && unfiltered(query)) return { ...page, total: Math.max(0, page.total - 1) };
  return page;
}

/** Whether a list's query is its state alone, so every album of that state is in its total. */
function unfiltered(query: ListKey[0]["query"]) {
  return query?.q === undefined && query?.strength === undefined && query?.suggested === undefined;
}
