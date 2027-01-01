// Browse › Artists (#263): the Artists the Releases credit, all of them or
// those of the sidebar's Collection, with their counts there, as Kumimono's
// list (#1067): a summary line, a filter on names and Variants, and sorting
// by name, sort name or Releases. The Credits filter can instead list the
// Artists nothing credits, in any scope, and delete several of them at once
// (#397).

import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { createFileRoute, Link, useNavigate } from "@tanstack/react-router";
import {
  Button,
  EmptyState,
  type ListFilter,
  ListPage,
  ListToolbar,
  ListView,
  PicksBar,
  SummaryLink,
  useIsPhone,
  useRowsPerPage,
} from "kumimono";
import { GitMerge, MicVocal, Plus, SearchX, Sparkles } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import type { ArtistSort, Credited, ListArtistsData, SortOrder } from "@/client";
import {
  artistSummaryOptions,
  listArtistsOptions,
  listSuggestedMergesOptions,
} from "@/client/@tanstack/react-query.gen";
import { NewArtistDialog } from "@/components/artist/new-artist";
import {
  artistColumnChoices,
  artistColumns,
  artistSortColumns,
  type ListedArtist,
} from "@/components/browse/artist-columns";
import { DeleteArtists } from "@/components/browse/delete-several";
import { yesNoFilter } from "@/components/browse/filter-sections";
import { kitSorts, loadError, Paging, sortId, sortOf } from "@/components/browse/list-parts";
import { pageCount, usePaging } from "@/components/browse/paging";
import { artistSorts, effectiveSort } from "@/components/browse/sort";
import { FillInDialog } from "@/components/fill-in/dialog";
import { FillInCard } from "@/components/fill-in/fill-in";
import { PageActions, PagePrimary } from "@/components/shell/page-slots";
import { SummaryLine } from "@/components/shell/summary-line";
import { FindMissingLinksDialog } from "@/components/suggested-links/find-missing-links";
import { useCollections } from "@/lib/catalogue";
import { formatNumber } from "@/lib/format";
import { pageSizeOf, restoreListView, useListView, useRememberSearch } from "@/lib/list-views";
import { type Scope, useScope } from "@/lib/scope";

type ArtistsSearch = {
  page?: number;
  q?: string;
  /** Include Artists credited only on Tracks. */
  tracks?: true;
  /** Only Artists that no Release or Track credits, in any scope. */
  uncredited?: true;
  /** Only Artists linked to MusicBrainz, or only those not. */
  musicbrainz?: boolean;
  /** Only Artists linked to Discogs, or only those not (#700). */
  discogs?: boolean;
  sort?: ArtistSort;
  order?: SortOrder;
  /** Items per page, overriding the User's for a shared link. */
  size?: number;
};

const sorts: readonly ArtistSort[] = ["relevance", "name", "sort_name", "releases", "appears_on", "copies", "ripped"];

function validateSearch(raw: Record<string, unknown>): ArtistsSearch {
  const page = Number(raw.page);
  return {
    page: Number.isInteger(page) && page > 1 ? page : undefined,
    q: typeof raw.q === "string" && raw.q.trim() ? raw.q : undefined,
    tracks: raw.tracks === true || raw.tracks === "true" ? true : undefined,
    uncredited: raw.uncredited === true || raw.uncredited === "true" ? true : undefined,
    musicbrainz:
      raw.musicbrainz === false || raw.musicbrainz === "false"
        ? false
        : raw.musicbrainz === true || raw.musicbrainz === "true"
          ? true
          : undefined,
    discogs:
      raw.discogs === false || raw.discogs === "false"
        ? false
        : raw.discogs === true || raw.discogs === "true"
          ? true
          : undefined,
    sort: sorts.includes(raw.sort as ArtistSort) ? (raw.sort as ArtistSort) : undefined,
    order: raw.order === "asc" || raw.order === "desc" ? raw.order : undefined,
    size: pageSizeOf(raw.size),
  };
}

export const Route = createFileRoute("/_app/artists/")({
  staticData: { title: "Artists" },
  validateSearch,
  // Opened with no parameters: the User's saved sort and filters (#384).
  beforeLoad: (load) => restoreListView(load, "artists", "/artists", validateSearch),
  component: Page,
});

function scopeQuery(scope: Scope): { collection_id?: number[] } {
  return scope === "all" ? {} : { collection_id: [scope] };
}

function Page() {
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const { scope } = useScope();
  const phone = useIsPhone();
  const collections = useCollections();
  const scopeName = scope === "all" ? undefined : (collections.byId.get(scope)?.name ?? "this Collection");

  /** Change the URL's search; anything but the page goes back to page 1. */
  const update = useCallback(
    (patch: Partial<ArtistsSearch>) =>
      void navigate({
        search: (prev) => {
          const next = { ...prev, page: undefined, ...patch };
          return Object.fromEntries(Object.entries(next).filter(([, v]) => v !== undefined)) as ArtistsSearch;
        },
        replace: "q" in patch,
      }),
    [navigate],
  );

  // Another scope is another list: back to its first page.
  const lastScope = useRef(scope);
  useEffect(() => {
    if (lastScope.current !== scope) {
      lastScope.current = scope;
      if (search.page) update({});
    }
  }, [scope, search.page, update]);

  const sort = sortId(effectiveSort(artistSorts, search.sort, search.order, !!search.q));
  const sorts = useMemo(() => kitSorts(artistSorts, artistSortColumns, !!search.q), [search.q]);
  const onSort = useCallback(
    (id: string) => {
      const next = sortOf<ArtistSort>(id);
      // Best match is what a search sorts by when the URL says nothing.
      if (next.sort === artistSorts.relevance) update({ sort: undefined, order: undefined });
      else update(next);
    },
    [update],
  );

  // Items per page: the URL's (a shared link), else the User's, else 50.
  const listView = useListView("artists");
  useRememberSearch(listView, search);
  const pageSize = useRowsPerPage(search.size ?? listView.pageSize);
  const onPageSize = (size: number) => {
    listView.setPageSize(size);
    update({ size: undefined });
  };

  const uncredited = !!search.uncredited;
  const credited: Credited = uncredited ? "none" : search.tracks ? "any" : "release";
  // Artists nothing credits are in no Collection, so the scope doesn't apply.
  const scoped = uncredited ? {} : scopeQuery(scope);
  const summary = useQuery(artistSummaryOptions({ query: { ...scoped, credited } }));
  const suggested = useQuery(listSuggestedMergesOptions());
  const pairs = suggested.data?.merges.length ?? 0;
  const page = search.page ?? 1;
  const query: ListArtistsData["query"] = {
    ...scoped,
    credited,
    q: search.q,
    has_musicbrainz: search.musicbrainz,
    has_discogs: search.discogs,
    sort: search.sort,
    order: search.order,
    limit: pageSize,
    offset: (page - 1) * pageSize,
  };
  const artists = useQuery({ ...listArtistsOptions({ query }), placeholderData: keepPreviousData });
  const filtered = !!search.q || search.musicbrainz != null || search.discogs != null;
  const onSearch = useCallback((q: string) => update({ q: q.trim() || undefined }), [update]);
  const reset = () =>
    update({ q: undefined, musicbrainz: undefined, discogs: undefined, tracks: undefined, uncredited: undefined });

  // Picked Artists, or all that match: for a Link search (#700) or a Fill-in
  // pull. Only those picked by hand can be deleted (#1304). A new page or
  // another filter starts with none.
  const [selection, setSelection] = useState<Set<string>>(() => new Set());
  const [allMatch, setAllMatch] = useState(false);
  const [finding, setFinding] = useState(false);
  const [filling, setFilling] = useState(false);
  const [adding, setAdding] = useState(false);
  const rows = useMemo<ListedArtist[]>(
    () =>
      (artists.data?.artists ?? []).map((artist, i) => ({
        artist,
        counts: artists.data!.counts[i],
        suggested: artists.data!.suggested_links?.[i],
      })),
    [artists.data],
  );
  const pageIds = rows.map(({ artist }) => String(artist.id));
  const selected = pageIds.filter((id) => selection.has(id)).map(Number);
  const listKey = JSON.stringify(query);
  const [selectionKey, setSelectionKey] = useState(listKey);
  const clear = () => {
    setSelection(new Set());
    setAllMatch(false);
  };
  if (selectionKey !== listKey) {
    setSelectionKey(listKey);
    clear();
  }
  const total = artists.data?.total ?? 0;
  const pickedCount = allMatch ? total : selected.length;
  const artistFilter = {
    q: search.q,
    credited,
    collection_id: "collection_id" in scoped ? scoped.collection_id : undefined,
    has_musicbrainz: search.musicbrainz,
    has_discogs: search.discogs,
  };
  const picks = allMatch ? { filter: artistFilter } : { ids: selected };
  const linked = { yes: "Linked", no: "Not linked" };
  const filters: ListFilter[] = [
    yesNoFilter("musicbrainz", "MusicBrainz", linked, search.musicbrainz, (musicbrainz) => update({ musicbrainz })),
    yesNoFilter("discogs", "Discogs", linked, search.discogs, (discogs) => update({ discogs })),
    {
      id: "credits",
      // One or the other: an Artist nothing credits isn't credited on a Track either.
      type: "single",
      label: "Credits",
      options: [
        { value: "tracks", label: "Include Artists credited only on Tracks" },
        { value: "uncredited", label: "Only Artists nothing credits" },
      ],
      value: uncredited ? "uncredited" : search.tracks ? "tracks" : undefined,
      onValueChange: (value) =>
        update({ uncredited: value === "uncredited" || undefined, tracks: value === "tracks" || undefined }),
    },
  ];
  const onPage = useCallback((to: number | undefined) => update({ page: to }), [update]);
  usePaging({
    page,
    pages: pageCount(total, pageSize),
    settled: !!artists.data && !artists.isPlaceholderData,
    onPage,
  });

  const nothing =
    uncredited && !filtered ? (
      <EmptyState
        icon={MicVocal}
        title="Every Artist is credited"
        actions={<Button icon="reset" onClick={reset}>Reset filters</Button>}
      >
        Each Artist is on a Release or a Track, so there are none to tidy up.
      </EmptyState>
    ) : filtered ? (
      <EmptyState icon={SearchX} title="No Artists match" actions={<Button icon="reset" onClick={reset}>Reset filters</Button>}>
        Nothing here matches what you're filtering for.
      </EmptyState>
    ) : (
      <EmptyState icon={MicVocal} title="No Artists yet">
        {scopeName
          ? `No Release with a Copy in ${scopeName} credits an Artist.`
          : "Add a Copy, and its Release's Artists show here."}
      </EmptyState>
    );

  return (
    <ListPage>
      <PagePrimary label="New Artist" icon={Plus} onClick={() => setAdding(true)} />
      {adding && <NewArtistDialog onClose={() => setAdding(false)} />}
      {pairs > 0 && (
        <PageActions>
          <Button icon={GitMerge} link={<Link to="/artists/suggested-merges" />}>
            Review {mergesText(pairs)}
          </Button>
        </PageActions>
      )}
      {summary.data && (
        <SummaryLine
          phones
          items={[
            `${formatNumber(summary.data.artists)} ${summary.data.artists === 1 ? "Artist" : "Artists"}${
              uncredited ? " nothing credits" : scopeName ? ` in ${scopeName}` : ""
            }`,
            summary.data.without_musicbrainz > 0 && (
              <SummaryLink link={<Link to="." search={(prev) => ({ ...prev, page: undefined, musicbrainz: false })} />}>
                {formatNumber(summary.data.without_musicbrainz)} not linked to MusicBrainz
              </SummaryLink>
            ),
            <SummaryLink link={<Link to="/artists/suggested-merges" />}>
              {pairs > 0 ? mergesText(pairs) : "Suggested merges"}
            </SummaryLink>,
            !!summary.data.suggested_links && (
              <SummaryLink link={<Link to="/suggested-links" search={{ kind: "artist" }} />}>
                {formatNumber(summary.data.suggested_links)} suggested{" "}
                {summary.data.suggested_links === 1 ? "link" : "links"}
              </SummaryLink>
            ),
          ]}
        />
      )}

      <FillInCard list="artists" />
      <ListToolbar
        search={{
          value: search.q ?? "",
          onValueChange: onSearch,
          label: "Filter Artists",
          placeholder: "Filter names, Variants…",
        }}
        filters={filters}
        onReset={reset}
        columns={{ choices: artistColumnChoices, hidden: listView.hidden, onHiddenChange: listView.setHidden }}
        sort={{ sorts, value: sort, onValueChange: onSort }}
      />
      <PicksBar
        count={pickedCount}
        matching={total}
        allMatchPicked={allMatch}
        pageAllPicked={pageIds.length > 0 && pageIds.every((id) => selection.has(id))}
        onSelectAll={uncredited ? undefined : () => setAllMatch(true)}
        onClear={clear}
      >
        {!uncredited && (
          <>
            <Button icon={Sparkles} onClick={() => setFilling(true)}>
              Fill-in pull…
            </Button>
            <Button icon="search" onClick={() => setFinding(true)}>
              Find missing links…
            </Button>
          </>
        )}
        <DeleteArtists ids={selected} allMatch={allMatch} onDeleted={clear} />
      </PicksBar>
      {filling && (
        <FillInDialog
          open={filling}
          onOpenChange={setFilling}
          list="artists"
          count={pickedCount}
          selection={{ artists: picks }}
        />
      )}
      <FindMissingLinksDialog
        open={finding}
        onOpenChange={setFinding}
        kind="artist"
        count={pickedCount}
        selection={{ artists: picks }}
      />
      <ListView<ListedArtist>
        label="Artists"
        columns={artistColumns(phone)}
        rows={rows}
        getRowId={({ artist }) => String(artist.id)}
        // What the User hides is the table's columns.
        hiddenColumns={phone ? undefined : listView.hidden}
        sorts={sorts}
        sort={sort}
        onSortChange={onSort}
        selection={allMatch ? new Set(pageIds) : selection}
        onSelectionChange={(next) => {
          setSelection(next);
          setAllMatch(false);
        }}
        getRowLabel={({ artist }) => artist.name.display.value}
        loading={artists.isPending}
        busy={artists.isPlaceholderData}
        error={artists.isError ? loadError("the Artists", artists.error, () => void artists.refetch()) : undefined}
        empty={artists.isPlaceholderData ? undefined : nothing}
        minWidth={896}
      />
      {rows.length > 0 && <Paging page={page} total={total} limit={pageSize} onPage={onPage} onPageSize={onPageSize} noun="Artists" />}
    </ListPage>
  );
}

/** "3 Suggested merges", for the summary line and the header's button. */
function mergesText(pairs: number): string {
  return `${formatNumber(pairs)} Suggested ${pairs === 1 ? "merge" : "merges"}`;
}
