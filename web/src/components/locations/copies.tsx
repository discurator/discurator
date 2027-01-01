// The Copies in a Location and every Location under it, in the Collection
// scope, as the Copies list's columns and phone rows, with its filter field
// and its Filters but for Location (#1228). Picked Copies move with "Move N
// Copies" in the picks bar.
//
// The sort and the filters are the User's, kept in `list_views.locations`, so
// they hold from one Location to the next. The search is the URL's (`q`), and
// is this Location's alone.

import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { EmptyState, ListToolbar, ListView, PicksBar, useRowsPerPage } from "kumimono";
import { LibraryBig } from "lucide-react";
import { useMemo, useState } from "react";

import type { Copy, CopySort, Location } from "@/client";
import { copySummaryOptions, listCopiesOptions } from "@/client/@tanstack/react-query.gen";
import { browseColumnChoices, copyColumns, copyRowActions, copySortColumns } from "@/components/browse/copy-columns";
import { copyFilterField, useCopyFilters } from "@/components/browse/copy-filters";
import { kitSorts, loadError, Paging, sortId, sortOf } from "@/components/browse/list-parts";
import { MoveToLocation } from "@/components/browse/move-copies";
import { NoCopiesMatch } from "@/components/browse/no-copies-match";
import { showsHoldings, showsRips } from "@/components/browse/rips";
import { type BrowseSearch, compact, filterCount, listQuery, scopeQuery, validateSearch } from "@/components/browse/search";
import { copySorts, effectiveSort } from "@/components/browse/sort";
import { useCopySheet } from "@/components/copy/open";
import { canEdit, useCollections, useLocations } from "@/lib/catalogue";
import { type Remembered, rememberedOf, useListView } from "@/lib/list-views";
import { useScope } from "@/lib/scope";

import { ScopeNotice, useHidden } from "./by-collection";

/** The saved sort and filters as Copies' search, without what a Location's Copies don't have. */
function searchOf(saved: Remembered, q: string | undefined): BrowseSearch {
  const search = validateSearch({ ...saved.filters, sort: saved.sort, order: saved.order, q });
  return compact({ ...search, view: undefined, location: undefined, sub: undefined, unplaced: undefined });
}

export function LocationCopies({
  location,
  q,
  onSearch,
}: {
  location: Location;
  q?: string;
  onSearch: (q: string | undefined) => void;
}) {
  const { scope } = useScope();
  const collections = useCollections();
  const locations = useLocations();
  const sheet = useCopySheet();
  const listView = useListView("locations");
  const search = searchOf(listView.saved, q);
  const update = (patch: Partial<BrowseSearch>) => {
    listView.remember(rememberedOf(compact({ ...search, ...patch })));
  };
  const reset = () => {
    onSearch(undefined);
    listView.remember(rememberedOf(compact({ sort: search.sort, order: search.order })));
  };
  const filtered = !!q || filterCount(search, scope) > 0;

  const sort = sortId(effectiveSort(copySorts, search.sort, search.order, !!q));
  const sorts = useMemo(() => kitSorts(copySorts, copySortColumns, !!q), [q]);
  const onSort = (id: string) => {
    const next = sortOf<CopySort>(id);
    // Best match is what a search sorts by when nothing else is picked.
    update(next.sort === copySorts.relevance ? { sort: undefined, order: undefined } : next);
  };
  const pageSize = useRowsPerPage(listView.pageSize);

  // Another Location, scope, sort or filter starts at its first page.
  const list = JSON.stringify([location.id, scope, search, pageSize]);
  const [paging, setPaging] = useState({ list, page: 1 });
  const page = paging.list === list ? paging.page : 1;
  const query = listQuery({ ...search, location: [location.id] }, scope, pageSize, (page - 1) * pageSize);
  const copies = useQuery({ ...listCopiesOptions({ query }), placeholderData: keepPreviousData });
  const rows = useMemo(() => copies.data?.copies ?? [], [copies.data]);
  const total = copies.data?.total ?? 0;

  // This page's picks only: another page, sort or Location starts with none.
  const [selection, setSelection] = useState<Set<string>>(() => new Set());
  const key = JSON.stringify(query);
  const [selectionKey, setSelectionKey] = useState(key);
  if (selectionKey !== key) {
    setSelectionKey(key);
    setSelection(new Set());
  }
  const picked = useMemo(() => rows.filter((c) => selection.has(String(c.id))).map((c) => c.id), [rows, selection]);

  const lookups = useMemo(
    () => ({ locations: locations.byId, collections: collections.byId }),
    [locations.byId, collections.byId],
  );
  const open = sheet.open;
  const columns = useMemo(() => copyColumns({ lookups, openCopy: open }), [lookups, open]);
  // Columns that would say nothing on this page, besides those the User hides.
  const hiddenColumns = useMemo(
    () => [
      ...listView.hidden,
      ...(scope === "all" ? [] : ["collection"]),
      ...(rows.some((copy) => copy.kind === "digital") ? [] : ["kind"]),
      ...(showsRips(rows) ? [] : ["rip"]),
      ...(showsHoldings(rows) ? [] : ["holdings"]),
    ],
    [listView.hidden, scope, rows],
  );

  // What the filters offer is what is here.
  const summary = useQuery({
    ...copySummaryOptions({ query: { ...scopeQuery(search, scope), location_id: [location.id] } }),
    placeholderData: keepPreviousData,
  });
  const collectionCounts = useMemo(
    () => new Map(location.collections.map((c) => [c.collection_id, c.total_copy_count])),
    [location.collections],
  );
  const filters = useCopyFilters({ search, update, scope, summary: summary.data, collections, collectionCounts });

  // The scope hides every Copy here: the notice says all there is to say.
  const hidden = useHidden(location);
  const settled = !!copies.data && !copies.isPlaceholderData;
  const here = scope === "all" ? location.total_copy_count : (collectionCounts.get(scope) ?? 0);
  if (settled && total === 0 && here === 0 && hidden) return <ScopeNotice location={location} />;

  return (
    <>
      <ScopeNotice location={location} />
      {(total > 0 || here > 0) && (
        <ListToolbar
          // Another Location's field starts empty, whatever is still being typed.
          key={location.id}
          search={{ ...copyFilterField, value: q ?? "", onValueChange: (to) => onSearch(to.trim() || undefined) }}
          filters={filters}
          onReset={reset}
          columns={{
            choices: browseColumnChoices.filter((c) => c.id !== "collection" || scope === "all"),
            hidden: listView.hidden,
            onHiddenChange: listView.setHidden,
          }}
          sort={{ sorts, value: sort, onValueChange: onSort }}
        />
      )}
      <PicksBar count={picked.length} onClear={() => setSelection(new Set())}>
        <MoveToLocation ids={picked} onMoved={() => setSelection(new Set())} />
      </PicksBar>
      <ListView<Copy>
        label="Copies here"
        columns={columns}
        rows={rows}
        getRowId={(copy) => String(copy.id)}
        current={sheet.current}
        hiddenColumns={hiddenColumns}
        sorts={sorts}
        sort={sort}
        onSortChange={onSort}
        actions={copyRowActions}
        selection={selection}
        onSelectionChange={setSelection}
        // A Copy in a Collection the User may only view can't be moved (#83).
        canSelect={(copy) => canEdit(collections.byId.get(copy.collection_id))}
        getRowLabel={(copy) => copy.release.title.display.value}
        loading={copies.isPending}
        busy={copies.isPlaceholderData}
        error={copies.isError ? loadError("the Copies", copies.error, () => void copies.refetch()) : undefined}
        empty={
          copies.isPlaceholderData ? undefined : filtered && here > 0 ? (
            <NoCopiesMatch search={search} scope={scope} reset={reset} />
          ) : (
            <EmptyState icon={LibraryBig} title="No Copies in this Location yet">
              Move Copies here from Browse, or set a Copy's Location in its Sheet.
            </EmptyState>
          )
        }
        minWidth={960}
      />
      {total > 0 && (
        <Paging
          page={page}
          total={total}
          limit={pageSize}
          onPage={(to) => setPaging({ list, page: to ?? 1 })}
          onPageSize={listView.setPageSize}
          noun="Copies"
        />
      )}
    </>
  );
}
