// A Collection's Suggested Copies tab ("Collection · first import from
// Discogs"): starting the import, its progress, a Location for the whole
// batch, a filter field, Filters and the order (`suggested-filters.ts`,
// #1235), and accepting or dismissing suggestions in bulk: the whole
// filter from the list's heading, or the picked ones from the picks bar
// (#530). An item that is one of the Collection's Copies already (one
// without a Discogs item) shows the Copy and why; accepting it links that
// Copy. Where several Copies may be it, or only the name matches, the row
// opens on which.

import { keepPreviousData, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Button,
  Card,
  EmptyState,
  EmptyValue,
  Fact,
  Facts,
  Field,
  Grid,
  ImageCell,
  type ListColumn,
  ListToolbar,
  ListView,
  NarrowPage,
  Notice,
  PicksBar,
  ProgressBar,
  QuickFilter,
  RadioCards,
  RetryButton,
  Row,
  SectionHeading,
  Skeleton,
  Stack,
  StatusCell,
  type StatusTone,
  Tag,
  Text,
  TextCell,
  TitleCell,
  toast,
  useIsPhone,
  useRowsPerPage,
} from "kumimono";
import {
  CircleCheck,
  ClipboardCheck,
  CloudDownload,
  Disc3,
  Plus,
  SearchX,
  TriangleAlert,
} from "lucide-react";
import { useCallback, useEffect, useState } from "react";

import type {
  Collection,
  CopyMatchEvidence,
  DiscogsImport,
  SleeveCondition,
  SuggestedCopy,
  SuggestedCopyCandidate,
  SuggestedCopyStatus,
} from "@/client";
import {
  acceptSuggestedCopiesMutation,
  changeSuggestedCopiesMutation,
  getDiscogsImportOptions,
  getSuggestedCopiesAcceptOptions,
  listSuggestedCopiesOptions,
  listDiscogsFieldsOptions,
  startDiscogsImportMutation,
} from "@/client/@tanstack/react-query.gen";
import { coverImage, loadError, Paging, sortId } from "@/components/browse/list-parts";
import { pageCount, usePaging } from "@/components/browse/paging";
import { unmappedOptions } from "@/components/collections/condition-options";
import {
  acceptListed,
  isNarrowed,
  noSuggestedFilters,
  suggestedColumnChoices,
  type SuggestedFilters,
  suggestedFilterSections,
  suggestedListSorts,
  suggestedQuery,
  suggestedSorts,
} from "@/components/collections/suggested-filters";
import { LocationPicker } from "@/components/locations/location-picker";
import { useCapability } from "@/lib/capabilities";
import { pathText, useLocations } from "@/lib/catalogue";
import { errorMessage, formatNumber, sentence } from "@/lib/format";
import { useListView } from "@/lib/list-views";
import type { CollectionTab } from "@/routes/_app/collections/$id";

import { scrollToCard } from "./needs-a-look";

/** Rows per page, unless the User chose their own. */
const defaultPageSize = 100;

export function SuggestedTab({ collection, onTab }: { collection: Collection; onTab: (tab: CollectionTab) => void }) {
  const id = collection.id;
  const linked = !!collection.discogs_username;
  const discogsImport = useQuery({ ...getDiscogsImportOptions({ path: { id } }), enabled: linked });
  if (!linked) {
    return (
      <EmptyState icon="unbind" title="Not linked to Discogs">
        Link {collection.name} to its Discogs account on the Discogs tab, then import its collection here.
      </EmptyState>
    );
  }
  if (discogsImport.isPending) {
    return (
      <Stack>
        <Skeleton shape="heading" width="1/3" />
        <Skeleton width="1/2" />
        <Skeleton width="2/3" />
      </Stack>
    );
  }
  if (discogsImport.isError) {
    return (
      <Notice
        tone="danger"
        title="Couldn't load the import"
        actions={<RetryButton onClick={() => void discogsImport.refetch()} />}
      >
        {errorMessage(discogsImport.error)}
      </Notice>
    );
  }
  const run = discogsImport.data;
  if (run.state === "not_started") return <StartImport collection={collection} />;
  return <Review collection={collection} run={run} onTab={onTab} />;
}

function StartImport({ collection }: { collection: Collection }) {
  const [location, setLocation] = useState<number | null>(null);
  const queryClient = useQueryClient();
  const start = useMutation({
    ...startDiscogsImportMutation(),
    onSuccess: () => void queryClient.invalidateQueries(),
  });
  return (
    <NarrowPage>
      <Card title={`Import from ${collection.discogs_username}`}>
        <Text>
          Every item of the Discogs collection becomes a Suggested Copy, with its folder, Conditions, Sleeve type and
          notes. You review and accept them before anything is added. A few hundred items take a few minutes.
        </Text>
        <Field label="Location for this batch">
          <LocationPicker value={location} onChange={setLocation} />
        </Field>
        {start.isError && <Notice tone="danger">{errorMessage(start.error)}</Notice>}
        <Row>
          <Button
            icon={CloudDownload}
            variant="primary"
            busy={start.isPending}
            onClick={() => start.mutate({ path: { id: collection.id }, body: { location_id: location } })}
          >
            Import from Discogs
          </Button>
        </Row>
      </Card>
    </NarrowPage>
  );
}

function Review({
  collection,
  run,
  onTab,
}: {
  collection: Collection;
  run: DiscogsImport;
  onTab: (tab: CollectionTab) => void;
}) {
  const id = collection.id;
  const [filters, setFilters] = useState<SuggestedFilters>(noSuggestedFilters);
  const [sort, setSort] = useState(suggestedSorts.initial);
  const [page, setPage] = useState(1);
  // The picked rows' ids, across pages.
  const [selected, setSelected] = useState<ReadonlySet<string>>(new Set());
  const [location, setLocation] = useState<number | null>(run.location_id ?? null);
  useEffect(() => setLocation(run.location_id ?? null), [run.location_id]);
  const phone = useIsPhone();
  const locations = useLocations();
  const locationOf = (row: SuggestedCopy) => {
    const its = row.location_id == null ? undefined : locations.byId.get(row.location_id);
    return its && pathText(its);
  };
  const queryClient = useQueryClient();
  // What an older server doesn't know: narrowing by more than the kind, the order, and the User's columns.
  const able = useCapability("suggested_copy_filters");
  const listView = useListView("suggested_copies");
  const pageSize = useRowsPerPage(listView.pageSize, defaultPageSize);
  const dismissed = filters.kind === "dismissed";
  const query = suggestedQuery(filters);
  const list = useQuery({
    ...listSuggestedCopiesOptions({
      path: { id },
      query: { ...query, ...(able && sort), limit: pageSize, offset: (page - 1) * pageSize },
    }),
    placeholderData: keepPreviousData,
  });
  // How many accepting everything listed takes: those that need a look are
  // left out, unless they are what's listed.
  const acceptable = useQuery({
    ...listSuggestedCopiesOptions({
      path: { id },
      query: { ...query, needs_review: filters.kind === "needs_review", limit: 1 },
    }),
    placeholderData: keepPreviousData,
    enabled: !dismissed,
  });
  const accepting = useQuery(getSuggestedCopiesAcceptOptions({ path: { id } }));
  const refresh = () => void queryClient.invalidateQueries();
  const change = useMutation({ ...changeSuggestedCopiesMutation(), onSuccess: refresh });
  const accept = useMutation({
    ...acceptSuggestedCopiesMutation(),
    onSuccess: () => {
      setSelected(new Set());
      refresh();
    },
    onError: (error) => toast.danger(errorMessage(error)),
  });
  const accept_run = accepting.data;
  const acceptRunning = accept_run?.state === "running";
  const importRunning = run.state === "running";
  const counts = run.suggestions;
  const rows = list.data?.suggested_copies ?? [];
  const total = list.data?.total ?? 0;
  const settled = !!list.data && !list.isPlaceholderData;
  const onPage = useCallback((to: number | undefined) => setPage(to ?? 1), []);
  usePaging({ page, pages: pageCount(total, pageSize), settled, onPage });
  const narrow = (patch: Partial<SuggestedFilters>) => {
    setFilters((prev) => ({ ...prev, ...patch }));
    setPage(1);
    setSelected(new Set());
  };
  const reset = () => narrow({ ...noSuggestedFilters, kind: dismissed ? "dismissed" : "all" });
  const wholeFilter = acceptable.data?.total ?? 0;
  const counted = settled && !!acceptable.data && !acceptable.isPlaceholderData;
  const leftOut = counted && !dismissed ? Math.max(0, total - wholeFilter) : 0;
  const busy = acceptRunning || accept.isPending || change.isPending;

  const acceptAll = () => accept.mutate({ path: { id }, body: acceptListed(filters) });
  const acceptSelected = () => accept.mutate({ path: { id }, body: { suggestions: [...selected].map(Number) } });
  const sorting = {
    sorts: suggestedListSorts,
    value: sortId(sort),
    onValueChange: (picked: string) => {
      setSort(suggestedSorts.options.find((option) => sortId(option) === picked) ?? suggestedSorts.initial);
      setPage(1);
    },
  };
  const choose = (row: SuggestedCopy, choice: number | "new") =>
    change.mutate(
      {
        path: { id },
        body:
          choice === "new"
            ? { suggestions: [row.id], new_copy: true }
            : { suggestions: [row.id], copy_id: choice },
      },
      { onError: (error) => toast.danger(errorMessage(error)) },
    );
  const dismissSelected = (dismissed: boolean) =>
    change.mutate(
      { path: { id }, body: { suggestions: [...selected].map(Number), dismissed } },
      {
        onSuccess: () => {
          toast.success(dismissed ? "Dismissed" : "Brought back");
          setSelected(new Set());
        },
      },
    );

  return (
    <Stack>
      <Card title={`Import from ${collection.discogs_username}`}>
        <Grid>
          <Stack gap="related">
            <ImportProgress run={run} />
            {accept_run && accept_run.state !== "not_started" && <AcceptProgress run={accept_run} />}
          </Stack>
          <Field label="Location for this batch">
            <LocationPicker
              value={location}
              disabled={busy}
              onChange={(next) => {
                setLocation(next);
                change.mutate(
                  { path: { id }, body: { suggestions: "all", location_id: next } },
                  { onSuccess: () => toast.success("The Location is set for every Suggested Copy") },
                );
              }}
            />
          </Field>
        </Grid>
        {run.error && !importRunning && <Notice tone="danger">{sentence(run.error)}</Notice>}
        {accept_run?.error && accept_run.state !== "running" && accept_run.state !== "finished" && (
          <Notice tone="danger">Accepting stopped: {accept_run.error} Accept them again to carry on.</Notice>
        )}
        {counts.matched_copy > 0 && !importRunning && (
          <Text size="small" muted>
            {formatNumber(counts.matched_copy)} {counts.matched_copy === 1 ? "item is a Copy" : "items are Copies"}{" "}
            {collection.name} has already: accepting{" "}
            {counts.matched_copy === 1 ? "it links that Copy" : "them links those Copies"} to Discogs, keeping your
            titles, and makes nothing new. Where the item and the Copy differ, Conflicts asks which to keep.
          </Text>
        )}
      </Card>
      {counts.needs_review > 0 && !importRunning && <UnmappedPointer collection={collection} run={run} onTab={onTab} />}
      <SectionHeading
        title="Suggested Copies"
        description={
          dismissed
            ? "Pick dismissed ones to bring back or accept them."
            : leftOut > 0
              ? `${formatNumber(leftOut)} that ${leftOut === 1 ? "needs" : "need"} a look ${leftOut === 1 ? "is" : "are"} left out`
              : undefined
        }
        actions={
          !dismissed && selected.size === 0 ? (
            <Button
              icon="check"
              variant="primary"
              disabled={acceptRunning || change.isPending || importRunning || acceptable.isPlaceholderData || wholeFilter === 0}
              busy={accept.isPending}
              onClick={acceptAll}
            >
              Accept {formatNumber(wholeFilter)} {wholeFilter === 1 ? "Copy" : "Copies"}
            </Button>
          ) : undefined
        }
      />
      <ListToolbar
        quickFilter={
          <QuickFilter
            label="Suggested Copies to show"
            value={dismissed ? "dismissed" : "review"}
            onValueChange={(next) => narrow({ ...noSuggestedFilters, kind: next === "dismissed" ? "dismissed" : "all" })}
            choices={[
              { value: "review", label: "To review", count: counts.pending },
              { value: "dismissed", label: "Dismissed", count: counts.dismissed },
            ]}
          />
        }
        search={
          able
            ? {
                value: filters.q,
                onValueChange: (q) => narrow({ q: q.trim() }),
                label: "Filter Suggested Copies",
                placeholder: "Filter titles, Artists…",
              }
            : undefined
        }
        filters={suggestedFilterSections({ filters, counts, page: able ? list.data : undefined, update: narrow })}
        onReset={reset}
        columns={
          able
            ? { choices: suggestedColumnChoices, hidden: listView.hidden, onHiddenChange: listView.setHidden }
            : undefined
        }
        sort={able ? sorting : undefined}
      />
      <PicksBar
        count={selected.size}
        otherPages={[...selected].filter((picked) => !rows.some((row) => String(row.id) === picked)).length}
        onClear={() => setSelected(new Set())}
      >
        <Button icon={dismissed ? "undo" : "close"} size="sm" disabled={busy} onClick={() => dismissSelected(!dismissed)}>
          {dismissed ? "Bring back" : "Dismiss"}
        </Button>
        <Button icon="check" size="sm" variant="primary" disabled={busy || importRunning} onClick={acceptSelected}>
          Accept {formatNumber(selected.size)} {selected.size === 1 ? "Copy" : "Copies"}
        </Button>
      </PicksBar>
      <ListView<SuggestedCopy>
        label="Suggested Copies"
        columns={columns(locations.byId)}
        rows={rows}
        getRowId={(row) => String(row.id)}
        getRowLabel={(row) => row.discogs_release.title}
        details={(row) =>
          phone || opens(row) ? (
            <SuggestionDetails
              row={row}
              location={locationOf(row)}
              busy={busy}
              onChoose={(choice) => choose(row, choice)}
            />
          ) : undefined
        }
        selection={selected}
        onSelectionChange={setSelected}
        // What the User hides is the table's columns.
        hiddenColumns={phone ? undefined : listView.hidden}
        sorts={able ? suggestedListSorts : undefined}
        sort={sorting.value}
        onSortChange={sorting.onValueChange}
        loading={list.isPending}
        busy={list.isPlaceholderData}
        error={list.isError ? loadError("the Suggested Copies", list.error, () => void list.refetch()) : undefined}
        empty={
          <NoSuggestions
            filtered={isNarrowed(filters)}
            dismissed={dismissed}
            importRunning={importRunning}
            onReset={reset}
          />
        }
        minWidth={1040}
      />
      {rows.length > 0 && (
        <Paging
          page={page}
          total={total}
          limit={pageSize}
          noun="Suggested Copies"
          onPage={onPage}
          onPageSize={
            able
              ? (size) => {
                  listView.setPageSize(size);
                  setPage(1);
                }
              : undefined
          }
        />
      )}
    </Stack>
  );
}

/** Why the list is empty: its filter, nothing dismissed, the import still reading, or all of it reviewed. */
function NoSuggestions({
  filtered,
  dismissed,
  importRunning,
  onReset,
}: {
  filtered: boolean;
  dismissed: boolean;
  importRunning: boolean;
  onReset: () => void;
}) {
  if (filtered) {
    return (
      <EmptyState
        icon={SearchX}
        title="No Suggested Copies match"
        actions={<Button icon="reset" onClick={onReset}>Reset filters</Button>}
      >
        Nothing here matches what you're filtering for.
      </EmptyState>
    );
  }
  if (dismissed) {
    return (
      <EmptyState icon={CircleCheck} title="Nothing dismissed">
        A Suggested Copy you dismiss shows here, where you can bring it back.
      </EmptyState>
    );
  }
  if (importRunning) {
    return (
      <EmptyState icon={CloudDownload} title="Reading the Discogs collection…">
        Suggested Copies show here as the import lists them.
      </EmptyState>
    );
  }
  return (
    <EmptyState icon={CircleCheck} title="Nothing to review">
      Every item of the Discogs collection is a Copy, or dismissed.
    </EmptyState>
  );
}

function ImportProgress({ run }: { run: DiscogsImport }) {
  const counts = run.suggestions;
  if (run.state === "running") {
    const listing = run.items_total == null || run.items_listed < run.items_total;
    const value = listing
      ? run.items_total
        ? run.items_listed / run.items_total
        : undefined
      : run.releases_total
        ? run.releases_fetched / run.releases_total
        : 1;
    return (
      <ProgressBar
        label={listing ? "Reading the Discogs collection" : "Fetching Discogs releases"}
        value={value}
        amount={
          listing
            ? `${formatNumber(run.items_listed)}${
                run.items_total != null ? ` of ${formatNumber(run.items_total)}` : ""
              } items`
            : `${formatNumber(run.releases_fetched)} of ${formatNumber(run.releases_total)}`
        }
      />
    );
  }
  return (
    <Text size="small" muted numbers>
      {run.items_total != null && `${formatNumber(run.items_total)} items on Discogs · `}
      {formatNumber(counts.pending)} to review
      {run.items_skipped > 0 && ` · ${formatNumber(run.items_skipped)} left out by the import filter`}
      {counts.failed > 0 && ` · ${formatNumber(counts.failed)} whose release couldn't be fetched`}
    </Text>
  );
}

function AcceptProgress({
  run,
}: {
  run: {
    state: string;
    total: number;
    accepted: number;
    skipped: number;
    releases_created: number;
    copies_linked?: number;
    error?: string | null;
  };
}) {
  if (run.state === "running") {
    const done = run.accepted + run.skipped;
    return (
      <ProgressBar
        label="Accepting"
        value={run.total ? done / run.total : 0}
        amount={`${formatNumber(done)} of ${formatNumber(run.total)}`}
      />
    );
  }
  if (run.state !== "finished") return null;
  return (
    <Text size="small" muted>
      Last accepted {formatNumber(run.accepted)} {run.accepted === 1 ? "Copy" : "Copies"}
      {(run.copies_linked ?? 0) > 0 &&
        ` (${formatNumber(run.copies_linked!)} linked to ${run.copies_linked === 1 ? "a Copy" : "Copies"} already here)`}
      {run.releases_created > 0 && `, making ${formatNumber(run.releases_created)} new Releases`}
      {run.skipped > 0 && `; ${formatNumber(run.skipped)} skipped`}.
    </Text>
  );
}

const becomes: Record<SuggestedCopyStatus, { label: string; tone: StatusTone; running?: boolean }> = {
  matched_copy: { label: "Existing Copy", tone: "success" },
  matched: { label: "Existing Release", tone: "success" },
  new_release: { label: "New Release", tone: "neutral" },
  waiting: { label: "Fetching release…", tone: "neutral", running: true },
  failed: { label: "Release not found", tone: "warning" },
};

/** Why a Copy may be the item, in words. */
const evidenceWords: Record<CopyMatchEvidence, string> = {
  release_id: "its Discogs release",
  barcode: "barcode",
  catalogue_number: "catalogue number",
  name: "artist and title",
};

function evidenceText(evidence: CopyMatchEvidence[]): string {
  return evidence.length === 0 ? "Your pick" : `Matches by ${evidence.map((e) => evidenceWords[e]).join(", ")}`;
}

/** What a row asks of the User before it's accepted, shortest first. */
function looks(row: SuggestedCopy): string[] {
  return [
    ...(undecided(row)
      ? [
          `${row.copy_candidates.length === 1 ? "May be a Copy you have" : `May be one of ${row.copy_candidates.length} Copies you have`}: pick it, or New Copy.`,
        ]
      : []),
    ...row.problems.map((problem) => `${problem.field} “${problem.value}” ${problem.message}`),
    ...(row.release_error ? [row.release_error] : []),
  ];
}

/** Whether Copies may be the item and nobody has said which. */
function undecided(row: SuggestedCopy): boolean {
  return row.copy_candidates.length > 0 && row.copy_choice === "auto" && !linkedCopy(row);
}

/** The Copy accepting the row links. */
function linkedCopy(row: SuggestedCopy): SuggestedCopyCandidate | undefined {
  return row.copy_candidates.find((c) => c.copy.id === row.copy_id);
}

/** Whether a row has more to show than its columns do. */
function opens(row: SuggestedCopy): boolean {
  return row.copy_candidates.length > 0 || !!row.notes || looks(row).length > 0;
}

function columns(locations: Map<number, { path: string[] }>): ListColumn<SuggestedCopy>[] {
  return [
    {
      id: "cover",
      header: "Cover",
      width: "image",
      phone: "media",
      cell: (row) => <ImageCell image={thumbnail(row)} placeholder={Disc3} />,
    },
    {
      id: "item",
      header: "Discogs item",
      width: "auto",
      phone: "title",
      cell: (row) => (
        <TitleCell
          detail={[row.discogs_release.artist, row.discogs_release.year].filter(Boolean).join(" · ")}
          meta={looks(row)[0]}
          metaIcon={{ icon: TriangleAlert, label: "Needs a look" }}
        >
          {row.discogs_release.title}
        </TitleCell>
      ),
    },
    {
      id: "becomes",
      header: "Becomes",
      width: "fit",
      phone: "meta",
      cell: (row) => {
        const { label, tone, running } = becomes[row.status];
        return (
          <StatusCell tone={tone} running={running}>
            {label}
          </StatusCell>
        );
      },
    },
    { id: "media", header: "Media", width: "fit", cell: (row) => <Grade condition={row.media_condition} /> },
    { id: "sleeve", header: "Sleeve", width: "fit", cell: (row) => <Grade condition={row.sleeve_condition} /> },
    {
      id: "folder",
      header: "Folder",
      width: "narrow",
      cell: (row) => (row.discogs_folder_name ? <TextCell>{row.discogs_folder_name}</TextCell> : <EmptyValue />),
    },
    {
      id: "notes",
      header: "Notes",
      width: "auto",
      cell: (row) => (row.notes ? <TextCell>{row.notes}</TextCell> : <EmptyValue />),
    },
    {
      id: "location",
      header: "Location",
      width: "auto",
      cell: (row) => {
        const location = row.location_id == null ? undefined : locations.get(row.location_id);
        return location ? (
          <TextCell>{pathText(location)}</TextCell>
        ) : (
          <TextCell>
            <EmptyValue>No Location</EmptyValue>
          </TextCell>
        );
      },
    },
  ];
}

function thumbnail(row: SuggestedCopy) {
  return row.discogs_release.thumbnail ? { src: row.discogs_release.thumbnail } : undefined;
}

/** A grade, in mono on a Tag; not graded is a muted "—". */
function Grade({ condition }: { condition: SleeveCondition | null | undefined }) {
  return condition ? <Tag mono>{condition}</Tag> : <EmptyValue />;
}

/**
 * What a row opens: what it needs a look for, which Copy it is where there
 * are some it may be, and on phones what the table's columns say.
 */
function SuggestionDetails({
  row,
  location,
  busy,
  onChoose,
}: {
  row: SuggestedCopy;
  location: string | undefined;
  busy: boolean;
  onChoose: (choice: number | "new") => void;
}) {
  const phone = useIsPhone();
  return (
    <Stack>
      {looks(row).map((look) => (
        <Text key={look} tone="warning">
          {look}
        </Text>
      ))}
      <CopyChoice row={row} busy={busy} onChoose={onChoose} />
      {(phone || row.notes) && (
        <Facts>
          {phone && (
            <>
              <Fact label="Media">
                <Grade condition={row.media_condition} />
              </Fact>
              <Fact label="Sleeve">
                <Grade condition={row.sleeve_condition} />
              </Fact>
              <Fact label="Folder">{row.discogs_folder_name ?? <EmptyValue />}</Fact>
              <Fact label="Location">{location ?? <EmptyValue>No Location</EmptyValue>}</Fact>
            </>
          )}
          <Fact label="Notes">{row.notes ?? <EmptyValue />}</Fact>
        </Facts>
      )}
    </Stack>
  );
}

/**
 * The account's own condition options that aren't mapped to a grade, which
 * left some suggestions' Conditions empty: where to map them, and running
 * the import again to fill those in.
 */
function UnmappedPointer({
  collection,
  run,
  onTab,
}: {
  collection: Collection;
  run: DiscogsImport;
  onTab: (tab: CollectionTab) => void;
}) {
  const fields = useQuery(listDiscogsFieldsOptions({ path: { id: collection.id } }));
  const queryClient = useQueryClient();
  const again = useMutation({
    ...startDiscogsImportMutation(),
    onSuccess: () => void queryClient.invalidateQueries(),
    onError: (error) => toast.danger("The import didn't start", { description: errorMessage(error) }),
  });
  const unmapped = unmappedOptions(fields.data?.fields ?? []);
  if (unmapped.length === 0) return null;
  const names = unmapped.map((o) => `“${o.value}”`).join(", ");
  const field = new Set(unmapped.map((o) => o.field)).size === 1 ? `a ${unmapped[0].field} option` : "Condition options";
  return (
    <Notice
      tone="warning"
      actions={
        <>
          <Button
            icon={ClipboardCheck}
            onClick={() => {
              onTab("discogs");
              scrollToCard("Condition options");
            }}
          >
            Map Condition options
          </Button>
          <Button
            icon="retry"
            busy={again.isPending}
            onClick={() => again.mutate({ path: { id: collection.id }, body: { location_id: run.location_id ?? null } })}
          >
            Run the import again
          </Button>
        </>
      }
    >
      Some suggestions need a look because {field} {unmapped.length === 1 ? "isn't" : "aren't"} mapped: {names}. Map{" "}
      {unmapped.length === 1 ? "it" : "them"} under Discogs › Condition options, then run the import again to fill those
      Conditions in.
    </Notice>
  );
}

/** Which Copy the item is: one of those it may be, with why, or a new one. */
function CopyChoice({
  row,
  busy,
  onChoose,
}: {
  row: SuggestedCopy;
  busy: boolean;
  onChoose: (choice: number | "new") => void;
}) {
  const locations = useLocations();
  if (row.copy_candidates.length === 0) return null;
  const picked = row.copy_choice === "new_copy" ? "new" : row.copy_id != null ? String(row.copy_id) : undefined;
  return (
    <RadioCards
      label={`Which Copy is ${row.discogs_release.title}`}
      disabled={busy}
      value={picked}
      onValueChange={(next) => onChoose(next === "new" ? "new" : Number(next))}
      options={[
        ...row.copy_candidates.map(({ copy, evidence }) => {
          const location = copy.location_id == null ? undefined : locations.byId.get(copy.location_id);
          return {
            value: String(copy.id),
            label: copy.release.title.display.value,
            description: [
              copy.release.artist_credit.display,
              location && pathText(location),
              evidenceText(evidence),
            ]
              .filter(Boolean)
              .join(" · "),
            picture: { image: coverImage(copy.release.front_image), placeholder: Disc3 },
          };
        }),
        { value: "new", label: "New Copy", description: "Adds it beside the Copies you have.", picture: { placeholder: Plus } },
      ]}
    />
  );
}
