import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { createFileRoute, Link, useNavigate } from "@tanstack/react-router";
import {
  Button,
  type DisplayStyle,
  EmptyState,
  isMediaSize,
  ListPage,
  ListToolbar,
  ListView,
  MediaGrid,
  MediaGridSkeleton,
  type MediaSize,
  MediaSizeControl,
  mediaSizes,
  MediaTile,
  Notice,
  PicksBar,
  RetryButton,
  StatusToggle,
  SummaryLink,
  useRowsPerPage,
} from "kumimono";
import { CloudDownload, Disc3, LibraryBig, Plus } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import type { Copy, CopySort, CopySummary } from "@/client";
import { copySummaryOptions, listCopiesOptions } from "@/client/@tanstack/react-query.gen";
import { CreditName, matchedLine, TextName } from "@/components/catalogue/names";
import { useCopySheet } from "@/components/copy/open";
import {
  browseColumnChoices,
  type CopyLookups,
  copyColumns,
  copyRowActions,
  copySortColumns,
} from "@/components/browse/copy-columns";
import { copyFilterField, useCopyFilters } from "@/components/browse/copy-filters";
import {
  coverImage,
  kitSorts,
  loadError,
  Paging,
  sortId,
  sortOf,
  verdictLegend,
  verdictMark,
} from "@/components/browse/list-parts";
import { DeleteCopies } from "@/components/browse/delete-several";
import { MoveToLocation } from "@/components/browse/move-copies";
import { NoCopiesMatch } from "@/components/browse/no-copies-match";
import { pageCount, usePaging } from "@/components/browse/paging";
import { copyRipState, showsHoldings, showsRips, summaryRips } from "@/components/browse/rips";
import {
  type BrowseSearch,
  type BrowseView,
  compact,
  filterCount,
  listQuery,
  defaultPageSize,
  scopeQuery,
  validateSearch,
} from "@/components/browse/search";
import { copySorts, effectiveSort } from "@/components/browse/sort";
import { PagePrimary } from "@/components/shell/page-slots";
import { SummaryLine } from "@/components/shell/summary-line";
import { useCollections, useLocations } from "@/lib/catalogue";
import { canEdit } from "@/lib/catalogue";
import { formatNumber } from "@/lib/format";
import { restoreListView, useListView, useRememberSearch } from "@/lib/list-views";
import { useScope } from "@/lib/scope";
import { useStored } from "@/lib/stored";

export const Route = createFileRoute("/_app/browse")({
  staticData: { title: "Copies" },
  validateSearch,
  // Opened with no parameters: the User's saved sort, view and filters (#384).
  beforeLoad: (load) => restoreListView(load, "copies", "/browse", validateSearch),
  component: Page,
});

const isBoolean = (v: unknown): v is boolean => typeof v === "boolean";

/** The URL and the server say `table`; the Kit calls it the List display style. */
const displayStyleOf = (view: BrowseView): DisplayStyle => (view === "table" ? "list" : "covers");
const viewOf = (style: DisplayStyle): BrowseView => (style === "list" ? "table" : "covers");

function Page() {
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const { scope } = useScope();
  const collections = useCollections();
  const locations = useLocations();

  // The URL's view: the User's saved one is put there on opening the list.
  const view: BrowseView = search.view ?? "table";
  const [showStatus, setShowStatus] = useStored("discurator.browse.status", true, isBoolean);
  const [coverSize, setCoverSize] = useStored<MediaSize>(
    "discurator.browse.cover-size",
    mediaSizes.initial,
    isMediaSize,
  );

  /** Change the URL's search; anything but the page goes back to page 1. */
  const update = useCallback(
    (patch: Partial<BrowseSearch>) =>
      void navigate({
        search: (prev) => compact({ ...prev, page: undefined, ...patch }),
        replace: "q" in patch,
      }),
    [navigate],
  );
  const reset = useCallback(
    () =>
      void navigate({
        search: (prev) => compact({ view: prev.view, sort: prev.sort, order: prev.order, size: prev.size }),
      }),
    [navigate],
  );
  // Items per page: the URL's (a shared link), else the User's, else the view's own.
  const listView = useListView("copies");
  useRememberSearch(listView, search);
  const limit = useRowsPerPage(search.size ?? listView.pageSize, defaultPageSize[view]);
  const onPageSize = useCallback(
    (size: number) => {
      listView.setPageSize(size);
      update({ size: undefined });
    },
    [listView, update],
  );

  const sort = useMemo(
    () => effectiveSort(copySorts, search.sort, search.order, !!search.q),
    [search.sort, search.order, search.q],
  );
  const sorts = useMemo(() => kitSorts(copySorts, copySortColumns, !!search.q), [search.q]);
  const onSort = useCallback(
    (id: string) => {
      const next = sortOf<CopySort>(id);
      // Best match is what a search sorts by when the URL says nothing.
      if (next.sort === copySorts.relevance) update({ sort: undefined, order: undefined });
      else update(next);
    },
    [update],
  );

  // Another scope is another list: back to its first page.
  const lastScope = useRef(scope);
  useEffect(() => {
    if (lastScope.current !== scope) {
      lastScope.current = scope;
      if (search.page) update({});
    }
  }, [scope, search.page, update]);

  const summary = useQuery(copySummaryOptions({ query: scopeQuery(search, scope) }));
  const filters = useCopyFilters({ search, update, scope, summary: summary.data, collections, locations });
  const onSearch = useCallback((q: string) => update({ q: q.trim() || undefined }), [update]);

  const lookups = useMemo<CopyLookups>(
    () => ({ locations: locations.byId, collections: collections.byId }),
    [locations.byId, collections.byId],
  );

  const covers = view === "covers";
  return (
    <ListPage>
      <PagePrimary label="Add Copy" icon={Plus} link={<Link to="/add" />} />
      {summary.data && <CopiesSummary summary={summary.data} view={search.view} />}
      <ListToolbar
        search={{ ...copyFilterField, value: search.q ?? "", onValueChange: onSearch }}
        filters={filters}
        onReset={reset}
        columns={{
          choices: browseColumnChoices.filter((c) => c.id !== "collection" || scope === "all"),
          hidden: listView.hidden,
          onHiddenChange: listView.setHidden,
        }}
        sort={{ sorts, value: sortId(sort), onValueChange: onSort }}
        displayStyle={{ value: displayStyleOf(view), onValueChange: (style) => update({ view: viewOf(style) }) }}
        controls={
          covers ? (
            <>
              {/* The Verdict marks need Rips (#52); until then there is nothing to show. */}
              {summary.data && summaryRips(summary.data) && (
                <StatusToggle pressed={showStatus} onPressedChange={setShowStatus} />
              )}
              <MediaSizeControl value={coverSize} onValueChange={setCoverSize} />
            </>
          ) : undefined
        }
      />
      {covers ? (
        <CoversView
          search={search}
          update={update}
          reset={reset}
          size={coverSize}
          showStatus={showStatus}
          summary={summary.data}
          limit={limit}
          onPageSize={onPageSize}
        />
      ) : (
        <ListStyle
          search={search}
          update={update}
          reset={reset}
          sorts={sorts}
          sort={sortId(sort)}
          onSort={onSort}
          lookups={lookups}
          summary={summary.data}
          limit={limit}
          onPageSize={onPageSize}
          hidden={listView.hidden}
        />
      )}
    </ListPage>
  );
}

/**
 * Beside the title (on phones, at the top of the content): how many Copies
 * are in scope, how many ripped and Suspect (#52), and how many without a
 * Location. The last two apply their filters.
 */
function CopiesSummary({ summary, view }: { summary: CopySummary; view?: BrowseView }) {
  const rips = summaryRips(summary);
  // Digital Copies (#498) have no rip state, so the ripped share is of the others.
  const physical = summary.total - summary.digital;
  return (
    <SummaryLine
      phones
      items={[
        count(summary.total, "Copy", "Copies"),
        summary.digital > 0 && (
          <SummaryLink link={<Link to="/browse" search={{ view, kind: ["digital"] }} />}>
            {formatNumber(summary.digital)} Digital
          </SummaryLink>
        ),
        rips &&
          `${formatNumber(rips.ripped)} ripped (${physical ? Math.round((rips.ripped / physical) * 100) : 0}%)`,
        !!rips?.suspect && (
          <SummaryLink link={<Link to="/browse" search={{ view, rip: ["suspect"] }} />}>
            {formatNumber(rips.suspect)} Suspect
          </SummaryLink>
        ),
        summary.without_location > 0 && (
          <SummaryLink link={<Link to="/browse" search={{ view, unplaced: true }} />}>
            {formatNumber(summary.without_location)} without Location
          </SummaryLink>
        ),
      ]}
    />
  );
}

type ViewProps = {
  search: BrowseSearch;
  /** Items per page. */
  limit: number;
  onPageSize: (size: number) => void;
  update: (patch: Partial<BrowseSearch>) => void;
  reset: () => void;
  summary?: CopySummary;
};

/** One page of the Copies, and the paging that a page past the end corrects. */
function useCopiesPage({ search, update, limit }: Pick<ViewProps, "search" | "update" | "limit">) {
  const { scope } = useScope();
  const page = search.page ?? 1;
  const query = listQuery(search, scope, limit, (page - 1) * limit);
  const copies = useQuery({ ...listCopiesOptions({ query }), placeholderData: keepPreviousData });
  const total = copies.data?.total ?? 0;
  const onPage = useCallback((to: number | undefined) => update({ page: to }), [update]);
  usePaging({ page, pages: pageCount(total, limit), settled: !!copies.data && !copies.isPlaceholderData, onPage });
  return { copies, page, total, onPage, key: JSON.stringify(query) };
}

/** The List display style: a table on desktops, phone rows on phones. */
function ListStyle({
  search,
  update,
  reset,
  sorts,
  sort,
  onSort,
  lookups,
  summary,
  limit,
  onPageSize,
  hidden,
}: ViewProps & {
  sorts: ReturnType<typeof kitSorts>;
  sort: string;
  onSort: (id: string) => void;
  lookups: CopyLookups;
  hidden: string[];
}) {
  const { scope } = useScope();
  const sheet = useCopySheet();
  const { copies, page, total, onPage, key } = useCopiesPage({ search, update, limit });
  const rows = copies.data?.copies;

  // Picked Copies, to move or delete: this page's only, so a new page or
  // another filter starts with none.
  const [selection, setSelection] = useState<Set<string>>(() => new Set());
  const [selectionKey, setSelectionKey] = useState(key);
  if (selectionKey !== key) {
    setSelectionKey(key);
    setSelection(new Set());
  }
  const pickedCopies = useMemo(() => (rows ?? []).filter((c) => selection.has(String(c.id))), [rows, selection]);
  const picked = useMemo(() => pickedCopies.map((c) => c.id), [pickedCopies]);

  const open = sheet.open;
  const columns = useMemo(() => copyColumns({ lookups, openCopy: open }), [lookups, open]);
  const shown = rows ?? [];
  // Columns that would say nothing on this page, besides those the User hides.
  const hiddenColumns = useMemo(
    () => [
      ...hidden,
      ...(scope === "all" ? [] : ["collection"]),
      // Only while the page has a Digital Copy: otherwise every row says Physical.
      ...(shown.some((copy) => copy.kind === "digital") ? [] : ["kind"]),
      ...(showsRips(shown) ? [] : ["rip"]),
      ...(showsHoldings(shown) ? [] : ["holdings"]),
    ],
    [hidden, scope, shown],
  );

  return (
    <>
      <PicksBar count={picked.length} onClear={() => setSelection(new Set())}>
        <MoveToLocation ids={picked} onMoved={() => setSelection(new Set())} />
        <DeleteCopies copies={pickedCopies} onDeleted={() => setSelection(new Set())} />
      </PicksBar>
      <ListView<Copy>
        label="Copies"
        columns={columns}
        rows={shown}
        getRowId={(copy) => String(copy.id)}
        current={sheet.current}
        hiddenColumns={hiddenColumns}
        sorts={sorts}
        sort={sort}
        onSortChange={onSort}
        actions={copyRowActions}
        selection={selection}
        onSelectionChange={setSelection}
        // A Copy in a Collection the User may only view can't be moved or deleted (#83).
        canSelect={(copy) => canEdit(lookups.collections.get(copy.collection_id))}
        getRowLabel={(copy) => copy.release.title.display.value}
        loading={copies.isPending}
        busy={copies.isPlaceholderData}
        error={copies.isError ? loadError("the Copies", copies.error, () => void copies.refetch()) : undefined}
        empty={copies.isPlaceholderData ? undefined : <NothingHere search={search} summary={summary} reset={reset} />}
        // The Kit's estimate from the column widths is wider than the columns need.
        minWidth={960}
      />
      {copies.data && (
        <Paging page={page} total={total} limit={limit} onPage={onPage} onPageSize={onPageSize} noun="Copies" />
      )}
    </>
  );
}

/** The Covers display style: one page of covers at a time, paged like the list. */
function CoversView({
  search,
  update,
  reset,
  size,
  showStatus,
  summary,
  limit,
  onPageSize,
}: ViewProps & { size: MediaSize; showStatus: boolean }) {
  const { copies, page, total, onPage } = useCopiesPage({ search, update, limit });

  if (copies.isPending) return <MediaGridSkeleton label="Copies" size={size} />;
  const error = copies.isError ? loadError("the Copies", copies.error, () => void copies.refetch()) : undefined;
  const failed = error && (
    <Notice tone="danger" title={error.title} actions={<RetryButton onClick={error.onRetry} />}>
      {error.description}
    </Notice>
  );
  if (!copies.data) return failed;
  if (total === 0 && !copies.isPlaceholderData) {
    return <NothingHere search={search} summary={summary} reset={reset} />;
  }
  const shown = copies.data.copies;
  const marks = showStatus && showsRips(shown);
  return (
    <>
      {failed}
      <MediaGrid label="Copies" size={size} busy={copies.isPlaceholderData} legend={marks ? verdictLegend : undefined}>
        {shown.map((copy) => (
          <MediaTile
            key={copy.id}
            title={<TextName text={copy.release.title} />}
            detail={<CreditName credit={copy.release.artist_credit} />}
            meta={matchedLine(copy.release.matched)}
            image={coverImage(copy.release.front_image)}
            placeholder={Disc3}
            status={marks ? verdictMark(copyRipState(copy)) : undefined}
            link={<Link to="/releases/$id" params={{ id: copy.release.id }} />}
          />
        ))}
      </MediaGrid>
      <Paging page={page} total={total} limit={limit} onPage={onPage} onPageSize={onPageSize} noun="Copies" />
    </>
  );
}

/** Nothing in scope yet, or nothing matching the filters. */
function NothingHere({
  search,
  summary,
  reset,
}: {
  search: BrowseSearch;
  summary?: CopySummary;
  reset: () => void;
}) {
  const { scope } = useScope();
  const filtered = filterCount(search, scope) > 0 || !!search.q;
  if (!filtered && (!summary || summary.total === 0)) {
    return (
      <EmptyState
        icon={LibraryBig}
        title="Start your Collection"
        actions={
          <>
            <Button variant="primary" icon="add" link={<Link to="/add" />}>
              Add Copy
            </Button>
            <Button icon={CloudDownload} link={<Link to="/collections" />}>Import from Discogs</Button>
          </>
        }
      >
        Scan a barcode to add your first Copy, or link a Discogs account to bring in the Collection
        you already have.
      </EmptyState>
    );
  }
  return <NoCopiesMatch search={search} scope={scope} reset={reset} />;
}

function count(n: number, one: string, many: string): string {
  return `${formatNumber(n)} ${n === 1 ? one : many}`;
}
