// Browse › Releases (#263): every Release, or those with a Copy in the
// sidebar's Collection, as Kumimono's list or covers (#1067), with a toolbar
// (search, filters, sort) and a summary line whose last two counts apply
// their filters. Picked Releases go to a Link search (#700) or a Fill-in
// pull (#877).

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
  useIsPhone,
  useRowsPerPage,
} from "kumimono";
import { Disc3, DiscAlbum, SearchX, Sparkles } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import type { ReleaseListSummary, ReleaseSort } from "@/client";
import { listReleasesOptions, releaseSummaryOptions } from "@/client/@tanstack/react-query.gen";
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
import { DeleteReleases } from "@/components/browse/delete-several";
import { pageCount, usePaging } from "@/components/browse/paging";
import {
  type ListedRelease,
  releaseColumnChoices,
  releaseColumns,
  releaseSortColumns,
} from "@/components/browse/release-columns";
import { releaseFilters } from "@/components/browse/release-filters";
import {
  compactReleases,
  type ReleasesSearch,
  releasesQuery,
  releasesScope,
  validateReleasesSearch,
} from "@/components/browse/release-search";
import { effectiveSort, releaseSorts } from "@/components/browse/sort";
import { CreditName, matchedLine, TextName } from "@/components/catalogue/names";
import { FillInDialog } from "@/components/fill-in/dialog";
import { FillInCard } from "@/components/fill-in/fill-in";
import { SummaryLine } from "@/components/shell/summary-line";
import { FindMissingLinksDialog } from "@/components/suggested-links/find-missing-links";
import { useCollections } from "@/lib/catalogue";
import { formatNumber } from "@/lib/format";
import { restoreListView, useListView, useRememberSearch } from "@/lib/list-views";
import { useScope } from "@/lib/scope";
import { useStored } from "@/lib/stored";
import { useUserNames } from "@/lib/user-names";

export const Route = createFileRoute("/_app/releases/")({
  staticData: { title: "Releases" },
  validateSearch: validateReleasesSearch,
  // Opened with no parameters: the User's saved sort, view and filters (#384).
  beforeLoad: (load) => restoreListView(load, "releases", "/releases", validateReleasesSearch),
  component: Page,
});

const isBoolean = (v: unknown): v is boolean => typeof v === "boolean";

function n(value: number): string {
  return formatNumber(value);
}

function Page() {
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const { scope } = useScope();
  const phone = useIsPhone();
  const collections = useCollections();
  const covers = search.view === "covers";
  const [coverSize, setCoverSize] = useStored<MediaSize>(
    "discurator.releases.cover-size",
    mediaSizes.initial,
    isMediaSize,
  );
  const [showStatus, setShowStatus] = useStored("discurator.releases.status", true, isBoolean);

  /** Change the URL's search; anything but the page goes back to page 1. */
  const update = useCallback(
    (patch: Partial<ReleasesSearch>) =>
      void navigate({
        search: (prev) => compactReleases({ ...prev, page: undefined, ...patch }),
        replace: "q" in patch,
      }),
    [navigate],
  );
  const reset = useCallback(
    () =>
      void navigate({
        search: (prev) => compactReleases({ view: prev.view, sort: prev.sort, order: prev.order, size: prev.size }),
      }),
    [navigate],
  );
  const onSearch = useCallback((q: string) => update({ q: q.trim() || undefined }), [update]);
  const onPage = useCallback((to: number | undefined) => update({ page: to }), [update]);

  const sort = sortId(effectiveSort(releaseSorts, search.sort, search.order, !!search.q));
  const sorts = useMemo(() => kitSorts(releaseSorts, releaseSortColumns, !!search.q), [search.q]);
  const onSort = useCallback(
    (id: string) => {
      const next = sortOf<ReleaseSort>(id);
      // Best match is what a search sorts by when the URL says nothing.
      if (next.sort === releaseSorts.relevance) update({ sort: undefined, order: undefined });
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

  // Items per page: the URL's (a shared link), else the User's, else 50.
  const listView = useListView("releases");
  useRememberSearch(listView, search);
  const pageSize = useRowsPerPage(search.size ?? listView.pageSize);
  const onPageSize = (size: number) => {
    listView.setPageSize(size);
    update({ size: undefined });
  };

  const summary = useQuery(releaseSummaryOptions({ query: releasesScope(search, scope) }));
  const page = search.page ?? 1;
  const releases = useQuery({
    ...listReleasesOptions({ query: releasesQuery(search, scope, pageSize, (page - 1) * pageSize) }),
    placeholderData: keepPreviousData,
  });
  const total = releases.data?.total ?? 0;
  const settled = !!releases.data && !releases.isPlaceholderData;
  usePaging({ page, pages: pageCount(total, pageSize), settled, onPage });
  const rows = useMemo<ListedRelease[]>(
    () =>
      (releases.data?.releases ?? []).map((release, i) => ({
        release,
        copies: releases.data!.copies[i],
        suggested: releases.data!.suggested_links?.[i],
      })),
    [releases.data],
  );
  const { nameOf } = useUserNames();
  const filters = releaseFilters({ search, update, scope, summary: summary.data, collections, nameOf });
  const filtered =
    !!search.q ||
    filters.some((filter) =>
      filter.type === "custom" ? filter.picked.length > 0 : filter.type === "single" ? filter.value : filter.value.length > 0,
    );

  // Picks (#700): those ticked, on any page, or all that match the filters,
  // for a Link search or a Fill-in pull (#877). Only those ticked can be deleted (#1304).
  const [selection, setSelection] = useState<Set<string>>(() => new Set());
  const [allMatch, setAllMatch] = useState(false);
  const [finding, setFinding] = useState(false);
  const [filling, setFilling] = useState(false);
  const listKey = JSON.stringify({ ...search, page: undefined, view: undefined });
  const [selectionKey, setSelectionKey] = useState(listKey);
  const clear = () => {
    setSelection(new Set());
    setAllMatch(false);
  };
  if (selectionKey !== listKey) {
    setSelectionKey(listKey);
    clear();
  }
  const pageIds = rows.map(({ release }) => String(release.id));
  const picked = allMatch ? new Set([...selection, ...pageIds]) : selection;
  const { limit: _limit, offset: _offset, sort: _sort, order: _order, ...filter } = releasesQuery(search, scope, 1, 0);
  const picks = allMatch ? { filter } : { ids: [...selection].map(Number) };
  const pickedCount = allMatch ? total : selection.size;

  const error = releases.isError ? loadError("the Releases", releases.error, () => void releases.refetch()) : undefined;
  const nothing = filtered ? (
    <EmptyState icon={SearchX} title="No Releases match" actions={<Button icon="reset" onClick={reset}>Reset filters</Button>}>
      Nothing here matches what you're filtering for.
    </EmptyState>
  ) : (
    <EmptyState icon={DiscAlbum} title="No Releases yet">
      {scope === "all" ? "Add a Copy, and its Release shows here." : "This Collection has no Copies yet."}
    </EmptyState>
  );

  return (
    <ListPage>
      {summary.data && <ReleasesSummary summary={summary.data} />}
      <FillInCard list="releases" />
      <ListToolbar
        search={{
          value: search.q ?? "",
          onValueChange: onSearch,
          label: "Filter Releases",
          placeholder: "Filter titles, Artists, Labels, catalogue numbers…",
        }}
        filters={filters}
        onReset={reset}
        columns={{ choices: releaseColumnChoices, hidden: listView.hidden, onHiddenChange: listView.setHidden }}
        sort={{ sorts, value: sort, onValueChange: onSort }}
        displayStyle={{
          value: covers ? "covers" : "list",
          // The URL and the server say `table`; the Kit calls it the List display style.
          onValueChange: (style: DisplayStyle) => update({ view: style === "list" ? "table" : "covers" }),
        }}
        controls={
          covers ? (
            <>
              <StatusToggle pressed={showStatus} onPressedChange={setShowStatus} />
              <MediaSizeControl value={coverSize} onValueChange={setCoverSize} />
            </>
          ) : undefined
        }
      />
      {filling && (
        <FillInDialog
          open={filling}
          onOpenChange={setFilling}
          list="releases"
          count={pickedCount}
          selection={{ releases: picks }}
        />
      )}
      <FindMissingLinksDialog
        open={finding}
        onOpenChange={setFinding}
        kind="release"
        count={pickedCount}
        selection={{ releases: picks }}
      />

      {covers ? (
        releases.isPending ? (
          <MediaGridSkeleton label="Releases" size={coverSize} />
        ) : (
          <>
            {error && (
              <Notice tone="danger" title={error.title} actions={<RetryButton onClick={error.onRetry} />}>
                {error.description}
              </Notice>
            )}
            {rows.length > 0 ? (
              <MediaGrid
                label="Releases"
                size={coverSize}
                busy={releases.isPlaceholderData}
                legend={showStatus ? verdictLegend : undefined}
              >
                {rows.map(({ release, copies }) => (
                  <MediaTile
                    key={release.id}
                    title={<TextName text={release.title} />}
                    detail={<CreditName credit={release.artist_credit} />}
                    meta={matchedLine(release.matched)}
                    image={coverImage(release.front_image)}
                    placeholder={Disc3}
                    status={showStatus ? verdictMark(copies.rip_state) : undefined}
                    link={<Link to="/releases/$id" params={{ id: release.id }} />}
                  />
                ))}
              </MediaGrid>
            ) : (
              settled && nothing
            )}
          </>
        )
      ) : (
        <>
          <PicksBar
            count={pickedCount}
            otherPages={allMatch ? 0 : [...selection].filter((id) => !pageIds.includes(id)).length}
            matching={total}
            allMatchPicked={allMatch}
            pageAllPicked={pageIds.length > 0 && pageIds.every((id) => selection.has(id))}
            onSelectAll={() => setAllMatch(true)}
            onClear={clear}
          >
            <Button icon={Sparkles} onClick={() => setFilling(true)}>
              Fill-in pull…
            </Button>
            <Button icon="search" onClick={() => setFinding(true)}>
              Find missing links…
            </Button>
            <DeleteReleases ids={[...selection].map(Number)} allMatch={allMatch} onDeleted={clear} />
          </PicksBar>
          <ListView<ListedRelease>
            label="Releases"
            columns={releaseColumns(phone)}
            rows={rows}
            getRowId={({ release }) => String(release.id)}
            // What the User hides is the table's columns.
            hiddenColumns={phone ? undefined : listView.hidden}
            sorts={sorts}
            sort={sort}
            onSortChange={onSort}
            selection={picked}
            onSelectionChange={(next) => {
              setSelection(next);
              setAllMatch(false);
            }}
            getRowLabel={({ release }) => release.title.display.value}
            loading={releases.isPending}
            busy={releases.isPlaceholderData}
            error={error}
            empty={releases.isPlaceholderData ? undefined : nothing}
          />
        </>
      )}
      {rows.length > 0 && (
        <Paging
          page={page}
          total={total}
          limit={pageSize}
          onPage={onPage}
          onPageSize={onPageSize}
          noun="Releases"
        />
      )}
    </ListPage>
  );
}

/**
 * Beside the title (on phones, above the toolbar): how many Releases and
 * Copies; the last counts apply their filters.
 */
function ReleasesSummary({ summary }: { summary: ReleaseListSummary }) {
  return (
    <SummaryLine
      phones
      items={[
        `${n(summary.releases)} ${summary.releases === 1 ? "Release" : "Releases"}`,
        `${n(summary.copies)} ${summary.copies === 1 ? "Copy" : "Copies"}`,
        summary.without_musicbrainz > 0 && (
          <SummaryLink link={<Link to="." search={{ musicbrainz: false }} />}>
            {n(summary.without_musicbrainz)} not linked to MusicBrainz
          </SummaryLink>
        ),
        summary.without_ripped_copy > 0 && (
          <SummaryLink link={<Link to="." search={{ ripped: false }} />}>
            {n(summary.without_ripped_copy)} without a Copy ripped
          </SummaryLink>
        ),
        !!summary.suggested_links && (
          <SummaryLink link={<Link to="/suggested-links" search={{ kind: "release" }} />}>
            {n(summary.suggested_links)} suggested {summary.suggested_links === 1 ? "link" : "links"}
          </SummaryLink>
        ),
      ]}
    />
  );
}
