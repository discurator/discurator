// A library's Scan tab (#79; design: "#79 Scan review"), an Administrator's:
// how the latest Scan is going or went, then its Found albums in four views, To
// review (with "Confirm N strong matches" and picks for bulk), Confirmed,
// Ignored, and Changes. A row opens the album's Sheet (`?album=<id>`).
// Nothing is confirmed by itself, and confirming changes nothing on the disk.

import { keepPreviousData, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { createFileRoute, Link, useLocation, useNavigate, useRouter } from "@tanstack/react-router";
import {
  Button,
  Code,
  Confirm,
  ListToolbar,
  Menu,
  MenuItem,
  MenuLabel,
  MenuSeparator,
  Notice,
  PicksBar,
  QuickFilter,
  Text,
  TextLink,
  TextList,
  toast,
  useIsPhone,
  useRowsPerPage,
} from "kumimono";
import { CircleCheck, DiscAlbum, FolderOpen, Layers, ScanSearch as ScanIcon, SearchX } from "lucide-react";
import { Fragment, type ReactNode, useCallback, useMemo, useState } from "react";

import type { ConfirmedFoundAlbums, FoundAlbum, FoundAlbumSort, MediaLibrary } from "@/client";
import {
  chooseForFoundAlbumsMutation,
  confirmFoundAlbumsMutation,
  getMediaLibraryOptions,
  ignoreFoundAlbumMutation,
  listFoundAlbumsOptions,
  listMediaLibraryScansOptions,
} from "@/client/@tanstack/react-query.gen";
import { loadError, Paging, sortId, sortOf } from "@/components/browse/list-parts";
import { pageCount, usePaging } from "@/components/browse/paging";
import { effectiveSort } from "@/components/browse/sort";
import { FoundAlbumSheet } from "@/components/media-libraries/found-album-sheet";
import { foundAlbumsChanged } from "@/components/media-libraries/found-album-cache";
import { foundAlbumColumns, foundAlbumListSorts, foundAlbumSorts } from "@/components/media-libraries/found-album-sorts";
import { folderName, FoundAlbumList, useAlbumActions } from "@/components/media-libraries/found-albums";
import { useMatchAgain } from "@/components/media-libraries/match-again";
import { ScanChanges } from "@/components/media-libraries/scan-changes";
import {
  compactScan,
  foundAlbumsQuery,
  type MatchFilter,
  type ScanSearch,
  type ScanView,
  validateScanSearch,
  viewStates,
} from "@/components/media-libraries/scan-search";
import { ScanStatus } from "@/components/media-libraries/scan-status";
import { StartScanDialog } from "@/components/media-libraries/start-scan";
import { EmptyState, ErrorAlert, RowsSkeleton } from "@/components/states";
import { isAdminOnly, useIsAdmin } from "@/lib/admin";
import { useCapability } from "@/lib/capabilities";
import { useCollections } from "@/lib/catalogue";
import { errorMessage, formatNumber } from "@/lib/format";
import { useListView } from "@/lib/list-views";
import { useUserNames } from "@/lib/user-names";

declare module "@tanstack/history" {
  interface HistoryState {
    /** This entry opened a Found album's Sheet over the one before it. */
    albumSheet?: true;
  }
}

export const Route = createFileRoute("/_app/media-libraries/$id/scan")({
  staticData: { title: "Media library", parent: { title: "Media libraries", to: "/media-libraries" } },
  validateSearch: validateScanSearch,
  component: Page,
});

function n(value: number): string {
  return formatNumber(value);
}

function Page() {
  const { id } = Route.useParams();
  const admin = useIsAdmin();
  const library = useQuery(getMediaLibraryOptions({ path: { id } }));
  if (!admin) {
    return (
      <Text muted>
        Scans and their review are an Administrator's.{" "}
        <TextLink link={<Link to="/media-libraries/$id" params={{ id }} />}>See the Holdings</TextLink>
      </Text>
    );
  }
  return library.data ? <ScanTab library={library.data} /> : null;
}

/** How many Found albums of a library are in a state. */
function useCount(libraryId: number, state: "pending" | "confirmed" | "ignored"): number | undefined {
  return useQuery(listFoundAlbumsOptions({ path: { id: libraryId }, query: { state, limit: 1 } })).data?.total;
}

function ScanTab({ library }: { library: MediaLibrary }) {
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const view: ScanView = search.view ?? "review";
  const [starting, setStarting] = useState(false);
  const scans = useQuery(listMediaLibraryScansOptions({ path: { id: library.id }, query: { limit: 1 } }));
  const scan = scans.data?.[0];
  const phone = useIsPhone();
  const pending = useCount(library.id, "pending");
  const confirmed = useCount(library.id, "confirmed");
  const ignored = useCount(library.id, "ignored");
  const summary = scan?.summary;
  const changes = summary
    ? summary.forgotten + summary.missing + summary.changed + summary.moved + summary.found_albums + summary.gone_albums
    : undefined;

  const update = useCallback(
    (patch: Partial<ScanSearch>) =>
      void navigate({ search: (prev) => compactScan({ ...prev, page: undefined, ...patch }), replace: "q" in patch }),
    [navigate],
  );

  if (scans.isPending) return <RowsSkeleton rows={6} />;
  if (scans.isError) {
    return (
      <ErrorAlert title="Couldn't load the Scans" onRetry={() => void scans.refetch()}>
        {errorMessage(scans.error)}
      </ErrorAlert>
    );
  }
  if (!scan && !pending) {
    return (
      <>
        <EmptyState
          icon={ScanIcon}
          title={`${library.name} hasn't been scanned yet`}
          actions={
            <Button icon={ScanIcon} onClick={() => setStarting(true)}>
              Start Scan
            </Button>
          }
        >
          A Scan finds the albums already in its folder as Found albums, for you to confirm or ignore. Nothing is
          confirmed by itself, and nothing on the disk changes.
        </EmptyState>
        <StartScanDialog library={library} open={starting} onOpenChange={setStarting} />
      </>
    );
  }

  const quickFilter = (
    <QuickFilter
      label="What to show"
      value={view}
      onValueChange={(to) =>
        void navigate({
          search: (prev) =>
            compactScan({
              view: to === "review" ? undefined : (to as ScanSearch["view"]),
              scan: to === "changes" ? prev.scan : undefined,
            }),
        })
      }
      choices={[
        { value: "review", label: "To review", count: pending },
        // A phone has room for the one count.
        { value: "confirmed", label: "Confirmed", count: phone ? undefined : confirmed },
        { value: "ignored", label: "Ignored", count: phone ? undefined : ignored },
        { value: "changes", label: "Changes", count: phone ? undefined : changes },
      ]}
    />
  );
  return (
    <>
      {scan && <ScanStatus library={library} scan={scan} pending={pending} />}
      {view === "changes" ? (
        <ScanChanges
          libraryId={library.id}
          scanId={search.scan}
          kind={search.kind}
          quickFilter={quickFilter}
          onScan={(scanId) => update({ scan: scanId, kind: undefined })}
          onKind={(kind) => update({ kind })}
        />
      ) : (
        <Albums library={library} view={view} search={search} update={update} quickFilter={quickFilter} />
      )}
    </>
  );
}

const matchNames: Record<MatchFilter, string> = { strong: "Strong", good: "Good", weak: "Weak", none: "Nothing matched" };

function albumCount(count: number): string {
  return count === 1 ? "1 Found album" : `${n(count)} Found albums`;
}

function Albums({
  library,
  view,
  search,
  update,
  quickFilter,
}: {
  library: MediaLibrary;
  view: Exclude<ScanView, "changes">;
  quickFilter: ReactNode;
  search: ScanSearch;
  update: (patch: Partial<ScanSearch>) => void;
}) {
  const navigate = useNavigate({ from: Route.fullPath });
  const router = useRouter();
  const location = useLocation();
  const collections = useCollections();
  const { nameOf } = useUserNames();
  const actions = useAlbumActions();
  const queryClient = useQueryClient();
  // What an older server doesn't know: the order, and the User's columns.
  const able = useCapability("review_list_filters");
  const listView = useListView("found_albums");
  const pageSize = useRowsPerPage(search.size ?? listView.pageSize);
  const sort = effectiveSort(foundAlbumSorts(view), search.sort, search.order, false);
  const page = search.page ?? 1;
  const albums = useQuery({
    ...listFoundAlbumsOptions({ path: { id: library.id }, query: { ...foundAlbumsQuery(search, pageSize, (page - 1) * pageSize), ...(able && sort) } }),
    placeholderData: keepPreviousData,
  });
  const strong = useQuery({
    ...listFoundAlbumsOptions({ path: { id: library.id }, query: { state: "pending", strength: "strong", limit: 1 } }),
    enabled: view === "review",
  }).data?.total;
  const rows = useMemo(() => albums.data?.found_albums ?? [], [albums.data]);
  const total = albums.data?.total ?? 0;

  // Picks, across pages; another view or filter is another list.
  const [selection, setSelection] = useState<Set<string>>(() => new Set());
  const clear = () => setSelection(new Set());
  const listKey = JSON.stringify([library.id, view, search.q, search.match]);
  const [selectionKey, setSelectionKey] = useState(listKey);
  if (selectionKey !== listKey) {
    setSelectionKey(listKey);
    clear();
  }
  const pickedIds = [...selection].map(Number);
  const matchAgain = useMatchAgain(library.id, clear);

  const [confirmingStrong, setConfirmingStrong] = useState(false);
  const [result, setResult] = useState<ConfirmedFoundAlbums>();
  const confirmMany = useMutation({
    ...confirmFoundAlbumsMutation(),
    onSuccess: (done) => {
      void foundAlbumsChanged(
        queryClient,
        done.confirmed.map((c) => ({
          id: c.found_album_id,
          media_library_id: library.id,
          from: "pending" as const,
          to: "confirmed" as const,
          patch: { holding_id: c.holding_id, copy_id: c.copy_id },
        })),
      );
      setResult(done);
      clear();
      setConfirmingStrong(false);
    },
    onError: (error) => !isAdminOnly(error) && toast.danger("Couldn't confirm them", { description: errorMessage(error) }),
  });
  const chooseMany = useMutation({
    ...chooseForFoundAlbumsMutation(),
    onSuccess: (done) => {
      void foundAlbumsChanged(
        queryClient,
        done.map((album) => ({ id: album.id, media_library_id: library.id, from: album.state, to: album.state, album })),
      );
      toast.success(`Changed the proposal of ${albumCount(done.length)}`);
    },
    onError: (error) => !isAdminOnly(error) && toast.danger("Couldn't change them", { description: errorMessage(error) }),
  });
  const ignoreOne = useMutation({ ...ignoreFoundAlbumMutation() });
  const ignoreMany = async (ids: number[]) => {
    const results = await Promise.allSettled(ids.map((id) => ignoreOne.mutateAsync({ path: { id } })));
    const failed = results.filter((r) => r.status === "rejected").length;
    void foundAlbumsChanged(
      queryClient,
      results.flatMap((r) =>
        r.status === "fulfilled"
          ? [{ id: r.value.id, media_library_id: library.id, from: viewStates[view], to: "ignored" as const, album: r.value }]
          : [],
      ),
    );
    clear();
    if (failed) toast.danger(`Couldn't ignore ${failed} of them`);
    else toast.success(`Ignored ${albumCount(ids.length)}`);
  };

  // The album's Sheet: opened here, Back closes it; Previous and Next go through the page.
  const open = useCallback(
    (album: { id: number }, replace = false) =>
      void navigate({
        search: (prev) => ({ ...prev, album: album.id }),
        state: (prev) => (replace ? prev : { ...prev, albumSheet: true }),
        replace,
      }),
    [navigate],
  );
  const close = useCallback(() => {
    if (location.state.albumSheet) router.history.back();
    else void navigate({ search: (prev) => ({ ...prev, album: undefined }), replace: true });
  }, [location.state.albumSheet, router, navigate]);
  const at = rows.findIndex((a) => a.id === search.album);
  const prev = at > 0 ? () => open(rows[at - 1], true) : undefined;
  const next = at >= 0 && at < rows.length - 1 ? () => open(rows[at + 1], true) : undefined;
  const position =
    at >= 0 ? `${n((page - 1) * pageSize + at + 1)} of ${n(total)} ${view === "review" ? "to review" : view}` : undefined;

  const onPage = useCallback((to: number | undefined) => update({ page: to }), [update]);
  const onSearch = useCallback((q: string) => update({ q: q.trim() || undefined }), [update]);
  const reset = () => update({ q: undefined, match: undefined });
  const sorting = {
    sorts: foundAlbumListSorts(view),
    value: sortId(sort),
    onValueChange: (id: string) => {
      // The order it comes in stays out of the URL.
      const initial = id === sortId(foundAlbumSorts(view).initial);
      update(initial ? { sort: undefined, order: undefined } : sortOf<FoundAlbumSort>(id));
    },
  };
  const settled = !!albums.data && !albums.isPlaceholderData;
  usePaging({ page, pages: pageCount(total, pageSize), settled, onPage });
  const strongMatches = `${n(strong ?? 0)} strong ${strong === 1 ? "match" : "matches"}`;
  const chooseCopy = (copy: Parameters<typeof chooseMany.mutate>[0]["body"]["copy"]) =>
    chooseMany.mutate({ path: { id: library.id }, body: { ids: pickedIds, copy } });

  return (
    <>
      {view === "review" && !!strong && (
        <Notice
          tone="success"
          title={`${n(strong)} ${strong === 1 ? "Found album matches" : "Found albums match"} strongly`}
          actions={<Button icon="check" onClick={() => setConfirmingStrong(true)}>Confirm {strongMatches}</Button>}
        >
          By their log's disc ID, or the MusicBrainz album ID in their tags. Confirming makes each a Holding of its
          files as they are, with the Copy its proposal says.
        </Notice>
      )}
      {result && <ConfirmResult result={result} rows={rows} onDismiss={() => setResult(undefined)} />}
      <ListToolbar
        quickFilter={quickFilter}
        search={{
          value: search.q ?? "",
          onValueChange: onSearch,
          label: "Filter Found albums",
          placeholder: "Filter folders, titles, Artists…",
        }}
        filters={
          view === "review"
            ? [
                {
                  id: "match",
                  type: "single",
                  label: "Match",
                  options: (Object.keys(matchNames) as MatchFilter[]).map((m) => ({ value: m, label: matchNames[m] })),
                  value: search.match,
                  onValueChange: (match) => update({ match: match as MatchFilter | undefined }),
                },
              ]
            : undefined
        }
        onReset={reset}
        columns={
          able
            ? { choices: foundAlbumColumns(view), hidden: listView.hidden, onHiddenChange: listView.setHidden }
            : undefined
        }
        sort={able ? sorting : undefined}
      />
      {view === "review" && (
        <PicksBar
          count={selection.size}
          otherPages={pickedIds.filter((id) => !rows.some((album) => album.id === id)).length}
          onClear={clear}
        >
          <Button
            icon="check"
            busy={confirmMany.isPending}
            onClick={() => confirmMany.mutate({ path: { id: library.id }, body: { ids: pickedIds } })}
          >
            Confirm {albumCount(pickedIds.length)}
          </Button>
          <Menu trigger={<Button icon={DiscAlbum}>Set Copy</Button>}>
            <MenuLabel>A new Digital Copy in</MenuLabel>
            {(collections.data ?? []).map((c) => (
              <MenuItem
                icon={Layers}
                key={c.id}
                detail={nameOf(c.owner)}
                onSelect={() => chooseCopy({ kind: "new_digital_copy", collection_id: c.id })}
              >
                {c.name}
              </MenuItem>
            ))}
            <MenuSeparator />
            <MenuItem icon={FolderOpen} onSelect={() => chooseCopy({ kind: "holding_only" })}>Holding only</MenuItem>
            <MenuItem icon="undo" onSelect={() => chooseCopy(null)}>Back to each proposal</MenuItem>
          </Menu>
          <Button icon="retry" busy={matchAgain.busy} onClick={() => matchAgain.matchAgain(pickedIds)}>
            Match again
          </Button>
          <Button icon="close" onClick={() => void ignoreMany(pickedIds)}>Ignore {albumCount(pickedIds.length)}</Button>
        </PicksBar>
      )}
      <FoundAlbumList
        rows={rows}
        view={view}
        loading={albums.isPending}
        busy={albums.isPlaceholderData}
        error={albums.isError ? loadError("the Found albums", albums.error, () => void albums.refetch()) : undefined}
        empty={settled ? <Empty view={view} filtered={!!search.q || !!search.match} onReset={reset} /> : undefined}
        libraryId={library.id}
        actions={actions}
        onOpen={open}
        current={search.album}
        hidden={listView.hidden}
        sorts={able ? sorting.sorts : undefined}
        sort={sorting.value}
        onSort={sorting.onValueChange}
        selection={view === "review" ? selection : undefined}
        onSelectionChange={view === "review" ? setSelection : undefined}
      />
      {rows.length > 0 && (
        <Paging
          page={page}
          total={total}
          limit={pageSize}
          onPage={onPage}
          onPageSize={(size) => {
            if (able) listView.setPageSize(size);
            update({ size: able ? undefined : size });
          }}
          noun="Found albums"
        />
      )}
      <Confirm
        open={confirmingStrong}
        onOpenChange={setConfirmingStrong}
        title={`Confirm ${strongMatches}?`}
        description="Each becomes a Holding of its files as they are, with the Copy its proposal says. Nothing on the disk changes; their lossless files are checked against their logs afterwards. One that can't be confirmed is skipped, saying why."
        action={`Confirm ${n(strong ?? 0)}`}
        cancel="Cancel"
        busy={confirmMany.isPending}
        onConfirm={() => confirmMany.mutate({ path: { id: library.id }, body: { strong: true } })}
      />
      <FoundAlbumSheet
        id={search.album}
        libraryId={library.id}
        actions={actions}
        onClose={close}
        onPrev={prev}
        onNext={next}
        position={position}
      />
    </>
  );
}

function Empty({
  view,
  filtered,
  onReset,
}: {
  view: Exclude<ScanView, "changes">;
  filtered: boolean;
  onReset: () => void;
}) {
  if (filtered) {
    return (
      <EmptyState
        icon={SearchX}
        title="No Found albums match"
        actions={<Button icon="reset" onClick={onReset}>Reset filters</Button>}
      />
    );
  }
  if (view === "review") {
    return (
      <EmptyState icon={CircleCheck} title="Every Found album is confirmed or ignored">
        Their tags and paths are the library's next: filter its Holdings by Tags differ or Paths out of date.
      </EmptyState>
    );
  }
  return <EmptyState icon={ScanIcon} title={view === "confirmed" ? "None confirmed yet" : "None ignored"} />;
}

/** What confirming several did: how many, and each skipped with why. */
function ConfirmResult({
  result,
  rows,
  onDismiss,
}: {
  result: ConfirmedFoundAlbums;
  rows: FoundAlbum[];
  onDismiss: () => void;
}) {
  const folders = new Map(rows.map((a) => [a.id, folderName(a)]));
  const s = result.skipped.length;
  return (
    <Notice
      tone="success"
      title={`${n(result.confirmed.length)} confirmed${s > 0 ? `, ${n(s)} skipped` : ""}`}
      data-testid="confirm-result"
      onDismiss={onDismiss}
    >
      {s > 0 && (
        <TextList
          items={[
            ...result.skipped.slice(0, 20).map((skip) => (
              <Fragment key={skip.found_album_id}>
                <Code>{folders.get(skip.found_album_id) ?? `Found album ${skip.found_album_id}`}</Code>: {skip.why}
              </Fragment>
            )),
            ...(s > 20 ? [`and ${n(s - 20)} more`] : []),
          ]}
        />
      )}
    </Notice>
  );
}
