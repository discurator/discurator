// A Media library's Holdings (#502; design: "Library · Holdings"): its
// counts (each a link that applies its filter), a notice of the Holdings
// with files the Agent can't write (#1095), and its Holdings as
// Kumimono's list, with the lists' toolbar and pages and the User's saved
// view (#384). A row opens the Holding's Sheet (`?holding=<id>`). An
// Administrator can pick Holdings, or all that match, for bulk jobs (#524). A
// Mirror's (#1200) say how each stands too, and none can be picked: the server
// alone changes its files. The library's name, Agent and tabs are the layout's
// (`$id.tsx`).

import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { Link, useLocation, useNavigate, useRouter } from "@tanstack/react-router";
import {
  Button,
  Code,
  EmptyState,
  ListToolbar,
  ListView,
  MenuItem,
  PicksBar,
  SummaryLine,
  SummaryLink,
  useIsPhone,
  useRowsPerPage,
} from "kumimono";
import { DiscAlbum, FolderOpen, SearchX } from "lucide-react";
import { useCallback, useMemo, useState } from "react";

import { type HoldingListItem, type HoldingSort, type HoldingSummary, listMediaLibraryHoldingIds, type MediaLibrary } from "@/client";
import {
  listBulkJobsOptions,
  listMediaLibraryHoldingsOptions,
  mediaLibraryHoldingSummaryOptions,
} from "@/client/@tanstack/react-query.gen";
import { kitSorts, loadError, Paging, sortId, sortOf } from "@/components/browse/list-parts";
import { pageCount, usePaging } from "@/components/browse/paging";
import { effectiveSort } from "@/components/browse/sort";
import { BulkActions } from "@/components/bulk/start";
import { useMediaLibraries } from "@/components/jobs/hooks";
import {
  holdingColumnChoices,
  holdingColumns,
  holdingSortColumns,
  holdingSorts,
  holdingsMinWidth,
  mirrorColumnChoices,
  mirrorSearch,
  mirrorSortColumns,
  mirrorSorts,
} from "@/components/media-libraries/holding-columns";
import { holdingFilters, type HoldingsPatch } from "@/components/media-libraries/holding-filters";
import {
  compactHoldings,
  holdingsFilters,
  holdingsQuery,
  type HoldingsSearch,
  isFiltered,
  validateHoldingsSearch,
} from "@/components/media-libraries/holding-search";
import { HoldingSheet } from "@/components/media-libraries/holding-sheet";
import { isMirror } from "@/components/media-libraries/mirrors";
import { UnwritableNotice } from "@/components/media-libraries/unwritable";
import { useIsAdmin } from "@/lib/admin";
import { useCollections } from "@/lib/catalogue";
import { bytes, formatNumber } from "@/lib/format";
import { currentRow, useListView, useRememberSearch } from "@/lib/list-views";
import { useUserNames } from "@/lib/user-names";

declare module "@tanstack/history" {
  interface HistoryState {
    /** This entry opened a Holding's Sheet over the one before it. */
    holdingSheet?: true;
  }
}

function n(value: number): string {
  return formatNumber(value);
}

/** `search` is the URL's, of the route that shows it (`validateHoldingsSearch`). */
export function HoldingsTab({ library, search: asked }: { library: MediaLibrary; search: HoldingsSearch }) {
  const navigate = useNavigate();
  const router = useRouter();
  const location = useLocation();
  const phone = useIsPhone();
  const admin = useIsAdmin();
  const mirror = isMirror(library);
  const search = mirror ? mirrorSearch(asked) : asked;
  const from = useMediaLibraries().get(library.follows?.source_media_library_id ?? 0)?.name;
  // A Mirror takes nothing the Bulk jobs do but a verify, which its page has.
  const picks = admin && !mirror;
  const collections = useCollections();
  const { nameOf } = useUserNames();

  /** Change the URL's search; anything but the page and the Sheet goes back to page 1. */
  const update = useCallback(
    (patch: HoldingsPatch) =>
      void navigate({
        to: ".",
        search: (prev) => compactHoldings({ ...validateHoldingsSearch(prev), page: undefined, ...patch }),
        replace: "q" in patch,
      }),
    [navigate],
  );
  const reset = useCallback(
    () => void navigate({ to: ".", search: (prev) => {
          const { sort, order, size } = validateHoldingsSearch(prev);
          return compactHoldings({ sort, order, size });
        } }),
    [navigate],
  );
  const onSearch = useCallback((q: string) => update({ q: q.trim() || undefined }), [update]);
  const onPage = useCallback((to: number | undefined) => update({ page: to }), [update]);
  const sort = sortId(effectiveSort(holdingSorts, search.sort, search.order, false));
  const sorts = useMemo(
    () => (mirror ? kitSorts(mirrorSorts, mirrorSortColumns, false) : kitSorts(holdingSorts, holdingSortColumns, false)),
    [mirror],
  );
  const onSort = useCallback((id: string) => update(sortOf<HoldingSort>(id)), [update]);

  const listView = useListView("holdings");
  // Another library has no Mirror to filter by.
  useRememberSearch(listView, { ...asked, mirror: undefined });
  const pageSize = useRowsPerPage(search.size ?? listView.pageSize);
  const onPageSize = (size: number) => {
    listView.setPageSize(size);
    update({ size: undefined });
  };

  const page = search.page ?? 1;
  const summary = useQuery({
    ...mediaLibraryHoldingSummaryOptions({ path: { id: library.id } }),
    enabled: !mirror,
  });
  // Its Bulk jobs not ended yet, on Jobs › Bulk jobs (#524).
  const bulkRunning = useQuery({
    ...listBulkJobsOptions({ query: { media_library_id: library.id, active: true, limit: 1 } }),
    enabled: picks,
  }).data?.total;
  const holdings = useQuery({
    ...listMediaLibraryHoldingsOptions({
      path: { id: library.id },
      query: holdingsQuery(search, pageSize, (page - 1) * pageSize),
    }),
    placeholderData: keepPreviousData,
  });
  const rows = holdings.data?.holdings ?? [];
  const total = holdings.data?.total ?? 0;
  const settled = !!holdings.data && !holdings.isPlaceholderData;
  usePaging({ page, pages: pageCount(total, pageSize), settled, onPage });

  // The Holdings an Administrator picked, across pages, or all that match.
  // Other filters are another list: the picks go.
  const [selection, setSelection] = useState<Set<string>>(() => new Set());
  const [allMatch, setAllMatch] = useState(false);
  const clear = () => {
    setSelection(new Set());
    setAllMatch(false);
  };
  const listKey = JSON.stringify([library.id, { ...holdingsFilters(search), sort: undefined, order: undefined }]);
  const [selectionKey, setSelectionKey] = useState(listKey);
  if (selectionKey !== listKey) {
    setSelectionKey(listKey);
    clear();
  }
  const pageIds = rows.map((h) => String(h.id));
  const pickedCount = allMatch ? total : selection.size;

  // The Holding's Sheet: opened here, Back closes it.
  const openHolding = useCallback(
    (holding: { id: number }) =>
      void navigate({
        to: ".",
        search: (prev) => ({ ...prev, holding: holding.id }),
        state: (prev) => ({ ...prev, holdingSheet: true }),
      }),
    [navigate],
  );
  const closeHolding = useCallback(() => {
    if (location.state.holdingSheet) router.history.back();
    else void navigate({ to: ".", search: (prev) => ({ ...prev, holding: undefined }), replace: true });
  }, [location.state.holdingSheet, router, navigate]);

  const nothing = isFiltered(search) ? (
    <EmptyState icon={SearchX} title="No Holdings match" actions={<Button icon="reset" onClick={reset}>Reset filters</Button>}>
      None of {library.name}'s {n(library.holding_count)} Holdings matches what you're filtering for.
    </EmptyState>
  ) : mirror ? (
    <EmptyState icon={FolderOpen} title={`No Holdings in ${library.name} yet`}>
      They come here as they're copied from {from ?? "its source"}.
    </EmptyState>
  ) : (
    <EmptyState icon={FolderOpen} title={`No Holdings in ${library.name} yet`}>
      Scan it to find the music already in <Code>{library.root_path}</Code>, or finish a Rip into it.
      {!admin && " An Administrator can scan it."}
    </EmptyState>
  );

  return (
    <>
      <UnwritableNotice library={library} />
      {/* A Mirror's header has its counts, and what's to do to its files is done in its source. */}
      {!mirror && <Counts library={library} summary={summary.data} bulkRunning={bulkRunning} />}

      <ListToolbar
        search={{
          value: search.q ?? "",
          onValueChange: onSearch,
          label: "Filter Holdings",
          placeholder: "Filter folders, titles, Artists…",
        }}
        filters={holdingFilters(search, update, collections, mirror, nameOf)}
        onReset={reset}
        columns={{ choices: mirror ? mirrorColumnChoices : holdingColumnChoices, hidden: listView.hidden, onHiddenChange: listView.setHidden }}
        sort={{ sorts, value: sort, onValueChange: onSort }}
      />

      {picks && (
        <PicksBar
          count={pickedCount}
          otherPages={allMatch ? 0 : [...selection].filter((id) => !pageIds.includes(id)).length}
          matching={total}
          allMatchPicked={allMatch}
          pageAllPicked={pageIds.length > 0 && pageIds.every((id) => selection.has(id))}
          onSelectAll={() => setAllMatch(true)}
          onClear={clear}
        >
          <BulkActions
            library={library}
            count={pickedCount}
            resolveIds={async () => {
              if (!allMatch) return [...selection].map(Number);
              const { data } = await listMediaLibraryHoldingIds({
                path: { id: library.id },
                query: holdingsFilters(search),
                throwOnError: true,
              });
              return data.ids;
            }}
          />
        </PicksBar>
      )}

      <ListView<HoldingListItem>
        label="Holdings"
        columns={holdingColumns(phone, openHolding, mirror)}
        rows={rows}
        getRowId={(holding) => String(holding.id)}
        current={currentRow(search.holding)}
        getRowLabel={(holding) => holding.title.display.value}
        // What the User hides is the table's columns.
        hiddenColumns={phone ? undefined : listView.hidden}
        sorts={sorts}
        sort={sort}
        onSortChange={onSort}
        actions={(holding) => ({
          menu: (
            <>
              <MenuItem icon="show" onSelect={() => openHolding(holding)}>Open</MenuItem>
              <MenuItem icon={DiscAlbum} link={<Link to="/releases/$id" params={{ id: holding.release_id }} />}>Open Release</MenuItem>
            </>
          ),
        })}
        selection={picks ? (allMatch ? new Set([...selection, ...pageIds]) : selection) : undefined}
        onSelectionChange={
          picks
            ? (next) => {
                // Unpicking one of all that match leaves this page's others picked.
                setSelection(next);
                setAllMatch(false);
              }
            : undefined
        }
        loading={holdings.isPending}
        busy={holdings.isPlaceholderData}
        error={
          holdings.isError ? loadError("the Holdings", holdings.error, () => void holdings.refetch()) : undefined
        }
        empty={settled ? nothing : undefined}
        minWidth={holdingsMinWidth(listView.hidden, mirror)}
      />
      {rows.length > 0 && (
        <Paging page={page} total={total} limit={pageSize} onPage={onPage} onPageSize={onPageSize} noun="Holdings" />
      )}

      <HoldingSheet
        id={search.holding}
        row={rows.find((h) => h.id === search.holding)}
        libraryName={library.name}
        onClose={closeHolding}
      />
    </>
  );
}

/**
 * "4,812 Holdings · 1.86 TB · 612 with tags that differ · …": the library's own counts
 * at once, then those of the summary as it comes (on a large library it
 * takes seconds, since it works out every Holding's tags and paths), each a
 * link that applies its filter.
 */
function Counts({
  library,
  summary,
  bulkRunning,
}: {
  library: MediaLibrary;
  summary: HoldingSummary | undefined;
  bulkRunning: number | undefined;
}) {
  const link = (count: number, label: string, filter: HoldingsSearch) =>
    count > 0 && (
      <SummaryLink link={<Link to="." search={filter} />}>
        {n(count)} {label}
      </SummaryLink>
    );
  return (
    <SummaryLine
      parts={[
        `${n(library.holding_count)} ${library.holding_count === 1 ? "Holding" : "Holdings"}`,
        bytes(library.holdings_size),
        ...(summary
          ? [
              link(summary.tags_differ, "with tags that differ", { tags_differ: true }),
              link(summary.paths_out_of_date, "with paths out of date", { paths_out_of_date: true }),
              link(summary.suspect, "Suspect", { verdict: ["suspect"] }),
              link(summary.unripped, "with no Rip", { unripped: true }),
              link(summary.holding_only, "Holding only", { holding_only: true }),
              link(summary.unwritable, "with files the Agent can't write", { unwritable: true }),
            ]
          : []),
        !!bulkRunning && (
          <SummaryLink link={<Link to="/jobs/bulk" search={{ library: library.id, view: "active" }} />}>
            {n(bulkRunning)} {bulkRunning === 1 ? "Bulk job" : "Bulk jobs"} not ended
          </SummaryLink>
        ),
      ]}
    />
  );
}
