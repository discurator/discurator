// How the signed-in User likes each list (#364, #384): its page size, its
// table's hidden columns, its sort, its view (table or covers) and its
// filters, kept in their preferences on the server
// (`preferences.list_views` of `GET /api/me`), so they follow the User to
// another device. A change shows at once and is saved behind it.
//
// Saves send only the fields they change, and the server changes the list
// field by field, so a tab whose `me` is out of date can't undo another
// tab's columns by saving its sort. Saves go one at a time, in the order
// they were made.
//
// A change not yet acknowledged is also kept in the tab's sessionStorage
// (#445). Leaving or reloading the page loses the queue: the save in
// flight lands later, or not at all, and the ones behind it go out at once,
// in no order, so the reloaded page's `me` can hold any mix of them. So the
// reloaded page puts the unacknowledged changes over `me` before restoring
// a list's view, and sends them again. The earlier page's save may still
// land after that, so the page then looks at the saved view a few times,
// and sends again what a late save undid.
//
// A list whose state lives in the URL (Copies, Releases, Artists, Jobs, Users,
// User groups):
// - `restoreListView` in the route's `beforeLoad` puts the saved view back
//   in the URL when the list is opened with no parameters: from another
//   page, or from a nav link (`openList`). A change within the list that
//   clears every parameter (a chip's ×, Reset, the default sort) isn't
//   opening it, and stays cleared (#433);
// - `useRememberSearch` in the page saves the URL's view once the User
//   changes it, so a shared link shows exactly what it says and saves
//   nothing until then.
// A Location's Copies keep their sort and filters here without a URL
// (`components/locations/copies.tsx`).
// The search itself (`q`), the page, a link's page size and an open Sheet
// are never remembered.

import { type QueryClient, useQuery, useQueryClient } from "@tanstack/react-query";
import type { HistoryState, ParsedHistoryState } from "@tanstack/history";
import { redirect } from "@tanstack/react-router";
import { toast } from "kumimono";
import { useEffect, useRef } from "react";

import {
  type ListLayout,
  type ListView,
  type ListViews,
  type ListViewUpdate,
  me,
  type SortOrder,
  updatePreferences,
  type User,
} from "@/client";
import { meOptions, meQueryKey } from "@/client/@tanstack/react-query.gen";

export type ListName = keyof ListViews;

/** The page sizes offered. */
export const pageSizes = [25, 50, 100, 200] as const;

/**
 * The shape of the filters this app saves. Saved filters of another version
 * are ignored. Raise it when a filter's meaning changes, not when one is
 * added or removed: each list's `validateSearch` drops one it doesn't know.
 */
export const FILTERS_VERSION = 1;

/** A page size the API takes, as from a URL. */
export function pageSizeOf(value: unknown): number | undefined {
  const n = Number(value);
  return Number.isInteger(n) && n >= 1 && n <= 200 ? n : undefined;
}

/** What a list remembers of its state, in its URL's terms. */
export type Remembered = {
  sort?: string;
  order?: SortOrder;
  view?: ListLayout;
  /** Each filter by its URL parameter. */
  filters?: Record<string, unknown>;
};

/** URL parameters that are never remembered. */
const transient = new Set(["q", "page", "size", "copy", "job", "holding"]);

/** Parameters that don't count as opening a list "with parameters": Sheets. */
const sheets = new Set(["copy", "job", "holding"]);

/** A list's `ListView` `current`: the row whose Sheet is open, by the id in the URL (#1137). */
export function currentRow(id: number | undefined): string | undefined {
  return id == null ? undefined : String(id);
}

/** What a URL's search says that a list remembers. */
export function rememberedOf(search: Record<string, unknown>): Remembered {
  const { sort, order, view, ...rest } = search;
  const filters = Object.fromEntries(
    Object.entries(rest).filter(([key, value]) => !transient.has(key) && value !== undefined),
  );
  const out: Remembered = {};
  if (typeof sort === "string") out.sort = sort;
  if (order === "asc" || order === "desc") out.order = order;
  if (view === "table" || view === "covers") out.view = view;
  if (Object.keys(filters).length) out.filters = filters;
  return out;
}

/** What the User saved for a list, in its URL's terms. */
export function savedOf(view: ListView | undefined): Remembered {
  if (!view) return {};
  const out: Remembered = {};
  if (view.sort) out.sort = view.sort;
  if (view.order) out.order = view.order;
  if (view.view) out.view = view.view;
  if (view.filters?.version === FILTERS_VERSION && Object.keys(view.filters.values).length) {
    out.filters = view.filters.values;
  }
  return out;
}

/** The same JSON for the same state, whatever order its keys are in. */
function canonical(value: unknown): string {
  return JSON.stringify(value, (_key, v: unknown) =>
    v && typeof v === "object" && !Array.isArray(v)
      ? Object.fromEntries(Object.entries(v).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)))
      : v,
  );
}

declare module "@tanstack/history" {
  interface HistoryState {
    /** A nav link to a list: opening it, even from the list itself (#433). */
    openList?: boolean;
  }
}

/** For a nav link to a list (`<Link state={openList}>`): it opens the list, restoring its saved view. */
export const openList = (state: ParsedHistoryState): HistoryState => ({ ...state, openList: true });

/** What `restoreListView` needs of a route's `beforeLoad` options. */
export type ListLoad<S> = {
  search: S;
  context: { queryClient: QueryClient };
  /** `enter`: from another page; `stay`: a change within the list. */
  cause: "preload" | "enter" | "stay";
  location: { state: { openList?: boolean } };
};

/**
 * For a route's `beforeLoad`: a list opened with no parameters (an open
 * Sheet aside) gets the User's saved view in its URL. Opened means entered
 * from another page, or by a nav link (`openList`); a change within the
 * list that leaves no parameters (`cause: "stay"`) is the User clearing
 * them, which `useRememberSearch` saves, so nothing is restored (#433).
 * The saved view goes through the route's own `validate`, so a filter or
 * sort it no longer knows is dropped.
 */
export function restoreListView<S extends object>(
  { search, context: { queryClient }, cause, location }: ListLoad<S>,
  list: ListName,
  to: string,
  validate: (raw: Record<string, unknown>) => S,
) {
  if (cause === "stay" && !location.state.openList) return;
  replayUnsaved(queryClient);
  // A `validate` may answer every key, with `undefined` for those not given
  // (Artists' does): only a key with a value counts.
  const given = (state: object) => Object.entries(state).filter(([, value]) => value !== undefined);
  if (given(search).some(([key]) => !sheets.has(key))) return;
  const saved = savedOf(queryClient.getQueryData<User>(meQueryKey())?.preferences.list_views[list]);
  const restored = validate({ ...saved.filters, sort: saved.sort, order: saved.order, view: saved.view });
  if (given(restored).length === 0) return;
  // Without `openList`, so going back to it is a change like any other.
  throw redirect({
    to,
    search: { ...restored, ...Object.fromEntries(given(search)) },
    state: (state: ParsedHistoryState): HistoryState => ({ ...state, openList: undefined }),
    replace: true,
  });
}

export type ListViewState = {
  /** The User's page size, if they picked one. */
  pageSize?: number;
  /** The columns they hide, by id. */
  hidden: string[];
  /** Their sort, view and filters. */
  saved: Remembered;
  setPageSize: (size: number) => void;
  setHidden: (hidden: string[]) => void;
  /** Save the sort, view and filters: those that differ from the saved ones. */
  remember: (state: Remembered) => void;
};

/** Saves, one at a time, in the order they were made. */
let saving: Promise<unknown> = Promise.resolve();
/** Saves made and not yet answered. */
let unsaved = 0;

/** `view` with `patch` applied as the server applies it: `null` clears a field. */
function patched(view: ListView | undefined, patch: ListViewUpdate): ListView {
  const next: Record<string, unknown> = { ...view };
  for (const [key, value] of Object.entries(patch)) {
    if (value === null) delete next[key];
    else if (value !== undefined) next[key] = value;
  }
  return next as ListView;
}

/** Where a tab keeps the changes not yet acknowledged, by list (#445). */
const UNSAVED_KEY = "discurator.list-views.unsaved";

type Unsaved = Partial<Record<ListName, ListViewUpdate>>;

function readUnsaved(): Unsaved {
  try {
    const raw = sessionStorage.getItem(UNSAVED_KEY);
    const parsed: unknown = raw ? JSON.parse(raw) : {};
    return parsed && typeof parsed === "object" && !Array.isArray(parsed) ? (parsed as Unsaved) : {};
  } catch {
    return {};
  }
}

function writeUnsaved(unsavedChanges: Unsaved) {
  try {
    if (Object.keys(unsavedChanges).length) sessionStorage.setItem(UNSAVED_KEY, JSON.stringify(unsavedChanges));
    else sessionStorage.removeItem(UNSAVED_KEY);
  } catch {
    // Without storage, a reload just after a change may show the older view.
  }
}

/** Whether this page has sent again what an earlier one left unacknowledged. */
let replayed = false;
/** The lists the User changed on this page: what a check after a replay leaves alone. */
const changedHere = new Set<ListName>();

/** When to look at the saved view again after a replay, in ms after it. */
const CHECKS = [1_000, 3_000, 8_000];

/**
 * Once per page: send again the changes a page before this one (a reload)
 * left unacknowledged, which also puts them over the cached `me`, so a
 * restore sees them whichever of the earlier page's saves have landed.
 */
export function replayUnsaved(queryClient: QueryClient) {
  if (replayed) return;
  replayed = true;
  const replay = readUnsaved();
  if (!Object.keys(replay).length) return;
  for (const [list, patch] of Object.entries(replay)) {
    if (patch) change(queryClient, list as ListName, patch, { replay: true });
  }
  void checkReplay(queryClient, replay);
}

/**
 * After a replay: look at the saved view a few times, and send again any
 * replayed field a late save from the earlier page put back, on a list the
 * User hasn't changed since.
 */
async function checkReplay(queryClient: QueryClient, replay: Unsaved) {
  let waited = 0;
  for (const at of CHECKS) {
    await new Promise((resolve) => setTimeout(resolve, at - waited));
    waited = at;
    await saving;
    let saved: ListViews;
    try {
      const { data } = await me({ throwOnError: true });
      saved = data.preferences.list_views;
    } catch {
      continue;
    }
    for (const [name, patch] of Object.entries(replay)) {
      const list = name as ListName;
      if (!patch || changedHere.has(list)) continue;
      const wanted = patched(undefined, patch) as Record<string, unknown>;
      const now = (saved[list] ?? {}) as Record<string, unknown>;
      const undone = Object.fromEntries(
        Object.keys(patch)
          .filter((key) => canonical(now[key] ?? null) !== canonical(wanted[key] ?? null))
          .map((key) => [key, (patch as Record<string, unknown>)[key]]),
      ) as ListViewUpdate;
      if (Object.keys(undone).length) change(queryClient, list, undone, { replay: true });
    }
  }
}

/**
 * Change the User's view of `list`: at once in the cache, then saved behind
 * the saves made before it, and kept in the tab until acknowledged.
 */
function change(
  queryClient: QueryClient,
  list: ListName,
  patch: ListViewUpdate,
  { replay = false }: { replay?: boolean } = {},
) {
  if (!replay) changedHere.add(list);
  // A refetch of `me` under way was asked before this change, and would
  // put the old view back when it lands.
  void queryClient.cancelQueries({ queryKey: meQueryKey() });
  queryClient.setQueryData<User>(
    meQueryKey(),
    (old) =>
      old && {
        ...old,
        preferences: {
          ...old.preferences,
          list_views: { ...old.preferences.list_views, [list]: patched(old.preferences.list_views[list], patch) },
        },
      },
  );
  const unsavedChanges = readUnsaved();
  writeUnsaved({ ...unsavedChanges, [list]: { ...unsavedChanges[list], ...patch } });
  unsaved += 1;
  saving = saving
    .then(async () => {
      // `keepalive`: a save made just before leaving the page still lands.
      const { data } = await updatePreferences({
        body: { list_views: { [list]: patch } },
        keepalive: true,
        throwOnError: true,
      });
      return data;
    })
    .then(
      (preferences) => {
        unsaved -= 1;
        // Only the last save's answer: an earlier one's lacks the changes
        // made since, which the cache already shows. The other preferences
        // are saved apart (lib/preferences.ts).
        if (unsaved === 0) {
          writeUnsaved({});
          const { list_views } = preferences;
          queryClient.setQueryData<User>(
            meQueryKey(),
            (me) => me && { ...me, preferences: { ...me.preferences, list_views } },
          );
          // A `me` asked since the change and still on its way may be from
          // before the save, and would put the old view back (#1408): ask
          // again in its place.
          void queryClient.refetchQueries({ queryKey: meQueryKey(), fetchStatus: "fetching" });
        }
      },
      (error: unknown) => {
        unsaved -= 1;
        // A save that didn't get through (the page going, the network) is
        // still to make, and the tab keeps it. One the server refused isn't.
        if (error instanceof Error) return;
        writeUnsaved({});
        toast.danger("Couldn't save how you like this list. It's back as it was.");
        void queryClient.invalidateQueries({ queryKey: meQueryKey() });
      },
    );
}

/**
 * The columns a list's table hides until the User picks their own (#1140):
 * since Kumimono 0.7 columns keep a minimum width, and at 1280px Copies and
 * Releases scrolled sideways with every column showing. A User who shows
 * every column saves an empty list, which the server keeps apart from none.
 */
export const defaultHiddenColumns: Partial<Record<ListName, string[]>> = {
  copies: ["photos", "sleeve"],
  releases: ["packaging", "status", "original_date"],
};

const noColumns: string[] = [];

export function useListView(list: ListName): ListViewState {
  const queryClient = useQueryClient();
  const view = useQuery(meOptions()).data?.preferences.list_views[list];
  // Lists without a URL of their own restore nothing, but still save.
  useEffect(() => replayUnsaved(queryClient), [queryClient]);
  return {
    pageSize: view?.page_size,
    hidden: view?.hidden_columns ?? defaultHiddenColumns[list] ?? noColumns,
    saved: savedOf(view),
    setPageSize: (page_size) => change(queryClient, list, { page_size }),
    setHidden: (hidden_columns) => change(queryClient, list, { hidden_columns }),
    remember: (state) => {
      // Only what differs from what is saved, so a tab out of date doesn't
      // undo another's choice of what it didn't change itself.
      const saved = savedOf(view);
      const patch: ListViewUpdate = {};
      if (state.sort !== saved.sort) patch.sort = state.sort ?? null;
      if (state.order !== saved.order) patch.order = state.order ?? null;
      if (state.view !== saved.view) patch.view = state.view ?? null;
      if (canonical(state.filters) !== canonical(saved.filters)) {
        patch.filters = state.filters ? { version: FILTERS_VERSION, values: state.filters } : null;
      }
      if (Object.keys(patch).length) change(queryClient, list, patch);
    },
  };
}

/**
 * Save a URL list's sort, view and filters whenever the User changes them
 * (not on opening it, so a shared link saves nothing until then), unless
 * they are what is saved already.
 */
export function useRememberSearch(listView: ListViewState, search: Record<string, unknown>) {
  const state = rememberedOf(search);
  const key = canonical(state);
  const shown = useRef(key);
  const latest = useRef({ listView, state });
  useEffect(() => {
    latest.current = { listView, state };
  });
  useEffect(() => {
    if (shown.current === key) return;
    shown.current = key;
    const { listView, state } = latest.current;
    if (canonical(listView.saved) !== key) listView.remember(state);
  }, [key]);
}
