// Suggested links (#700; design: "Discurator 1.5 Suggested links", the
// page "The Suggested links page"): one queue for Releases and Artists, in
// Scan review's shape (#79). To review | Dismissed, Filters, the "N match
// strongly" banner with "Link N strong matches…" behind a confirmation,
// picks that link the preselected or dismiss, and rows that open a Sheet
// with Previous and Next. Nothing is linked without a User; a row left
// alone changes nothing.

import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { createFileRoute, Link, useNavigate } from "@tanstack/react-router";
import {
  Button,
  Confirm,
  EmptyState,
  type ListColumn,
  type ListFilter,
  ListPage,
  ListToolbar,
  ListView,
  MenuItem,
  Notice,
  NumberCell,
  PicksBar,
  QuickFilter,
  type RowActions,
  StatusCell,
  SummaryLink,
  Text,
  TextCell,
  TitleCell,
  ToneText,
  useIsPhone,
  useRowsPerPage,
} from "kumimono";
import { CircleCheck, DiscAlbum, GitMerge, Link2, MicVocal, SearchX } from "lucide-react";
import { type ReactNode, useCallback, useState } from "react";

import type {
  ListSuggestedLinksData,
  SortOrder,
  Strength,
  SuggestedLink,
  SuggestedLinkCounts,
  SuggestedLinkSort,
} from "@/client";
import { listSuggestedLinksOptions } from "@/client/@tanstack/react-query.gen";
import { kitSorts, loadError, Paging, sortId, sortOf } from "@/components/browse/list-parts";
import { pageCount, usePaging } from "@/components/browse/paging";
import { effectiveSort } from "@/components/browse/sort";
import { FactsLine, labelsLine } from "@/components/catalogue/facts";
import { PageActions } from "@/components/shell/page-slots";
import { SummaryLine } from "@/components/shell/summary-line";
import { useLinkActions } from "@/components/suggested-links/actions";
import { FindMissingLinksDialog } from "@/components/suggested-links/find-missing-links";
import { LastSearchLine, LinkSearchCard, useLinkSearch } from "@/components/suggested-links/link-search";
import { LinkSheet } from "@/components/suggested-links/link-sheet";
import { SourcePair, strengthTones } from "@/components/suggested-links/marks";
import {
  dismissedColumns,
  dismissedSorts,
  linkSortColumns,
  reviewColumns,
  reviewSorts,
} from "@/components/suggested-links/sorts";
import {
  at,
  candidateFacts,
  count,
  n,
  objectName,
  sentence,
  sourceNames,
  strengthNames,
} from "@/components/suggested-links/text";
import { useCapability } from "@/lib/capabilities";
import { currentRow, useListView } from "@/lib/list-views";
import { type NameOf, useUserNames } from "@/lib/user-names";

type SuggestedLinkFilter = NonNullable<ListSuggestedLinksData["query"]>;

type Best = Strength | "elsewhere" | "failed";

export type LinksSearch = {
  view?: "dismissed";
  /** A title, a name or an Artist credit, searched, and the candidates' titles. */
  q?: string;
  kind?: "release" | "artist";
  source?: "musicbrainz" | "discogs";
  best?: Best;
  preselected?: boolean;
  sort?: SuggestedLinkSort;
  order?: SortOrder;
  page?: number;
  size?: number;
  /** The open Suggested link. */
  link?: number;
};

function validateSearch(search: Record<string, unknown>): LinksSearch {
  const one = <T extends string>(value: unknown, allowed: readonly T[]): T | undefined =>
    allowed.includes(value as T) ? (value as T) : undefined;
  const int = (value: unknown) => {
    const parsed = Number(value);
    return Number.isInteger(parsed) && parsed > 0 ? parsed : undefined;
  };
  return {
    view: one(search.view, ["dismissed"] as const),
    q: typeof search.q === "string" && search.q.trim() ? search.q : undefined,
    kind: one(search.kind, ["release", "artist"] as const),
    source: one(search.source, ["musicbrainz", "discogs"] as const),
    best: one(search.best, ["strong", "good", "weak", "elsewhere", "failed"] as const),
    preselected: search.preselected === true || search.preselected === "true" ? true : search.preselected === false || search.preselected === "false" ? false : undefined,
    sort: one(search.sort, Object.keys(linkSortColumns) as SuggestedLinkSort[]),
    order: one(search.order, ["asc", "desc"] as const),
    page: int(search.page),
    size: int(search.size),
    link: int(search.link),
  };
}

export const Route = createFileRoute("/_app/suggested-links")({
  staticData: { title: "Suggested links" },
  validateSearch,
  component: Page,
});

function filterOf(search: LinksSearch, pageSize: number): SuggestedLinkFilter {
  const best = search.best;
  return {
    dismissed: search.view === "dismissed",
    q: search.q,
    kind: search.kind,
    source: search.source,
    strength: best === "strong" || best === "good" || best === "weak" ? best : undefined,
    linked_elsewhere: best === "elsewhere" ? true : undefined,
    lookup_failed: best === "failed" ? true : undefined,
    preselected: search.preselected,
    limit: pageSize,
    offset: ((search.page ?? 1) - 1) * pageSize,
  };
}

/** Nothing filtered. */
const noFilters: Partial<LinksSearch> = {
  q: undefined,
  kind: undefined,
  source: undefined,
  best: undefined,
  preselected: undefined,
};

function Page() {
  const { nameOf } = useUserNames();
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const phone = useIsPhone();
  const dismissed = search.view === "dismissed";
  const page = search.page ?? 1;
  // What an older server doesn't know: the order, and the User's columns.
  const able = useCapability("review_list_filters");
  const listView = useListView("suggested_links");
  const pageSize = useRowsPerPage(search.size ?? listView.pageSize);
  // A sort the view has: Dismissed has no Strength, To review no Dismissed.
  const viewSorts = dismissed ? dismissedSorts : reviewSorts;
  const inView = viewSorts.options.some((option) => option.sort === search.sort);
  const sort = effectiveSort(viewSorts, inView ? search.sort : undefined, search.order, false);
  const update = useCallback(
    (patch: Partial<LinksSearch>) =>
      void navigate({ search: (prev) => ({ ...prev, page: undefined, link: undefined, ...patch }) }),
    [navigate],
  );
  const onPage = useCallback((to: number | undefined) => update({ page: to }), [update]);
  const onSearch = useCallback((q: string) => update({ q: q.trim() || undefined }), [update]);
  const reset = () => update(noFilters);
  const links = useQuery({
    ...listSuggestedLinksOptions({ query: { ...filterOf(search, pageSize), ...(able && sort) } }),
    placeholderData: keepPreviousData,
  });
  // The quick filter's and the line's counts, whatever is filtered.
  const toReview = useQuery(listSuggestedLinksOptions({ query: { limit: 1 } })).data;
  const dismissedCount = useQuery(listSuggestedLinksOptions({ query: { limit: 1, dismissed: true } })).data?.total;
  const linkSearch = useLinkSearch();
  const latest = linkSearch.data?.search ?? undefined;
  const previous = linkSearch.data?.previous ?? undefined;
  const actions = useLinkActions();
  const [finding, setFinding] = useState(false);
  const [confirming, setConfirming] = useState(false);
  const [selection, setSelection] = useState<Set<string>>(() => new Set());
  const listKey = JSON.stringify({ ...search, page: undefined, link: undefined });
  const [selectionKey, setSelectionKey] = useState(listKey);
  const clear = () => setSelection(new Set());
  if (selectionKey !== listKey) {
    setSelectionKey(listKey);
    clear();
  }
  const total = links.data?.total ?? 0;
  const settled = !!links.data && !links.isPlaceholderData;
  usePaging({ page, pages: pageCount(total, pageSize), settled, onPage });
  const rows = links.data?.links ?? [];
  const picked = rows.filter((row) => selection.has(String(row.id)));
  const open = rows.findIndex((row) => row.id === search.link);
  const opened = open >= 0 ? rows[open] : undefined;
  const openLink = (link: SuggestedLink | undefined) =>
    void navigate({ search: (prev) => ({ ...prev, link: link?.id }), replace: !!search.link });
  const sorts = kitSorts(viewSorts, linkSortColumns, false);
  const sorting = {
    sorts,
    value: sortId(sort),
    onValueChange: (id: string) => {
      // The order it comes in stays out of the URL.
      const initial = id === sortId(viewSorts.initial);
      update(initial ? { sort: undefined, order: undefined } : sortOf<SuggestedLinkSort>(id));
    },
  };
  const running = latest?.state === "running";
  const counts = toReview?.counts;
  const strong = links.data?.strong_preselected ?? 0;
  const strongMatches = `${n(strong)} strong ${strong === 1 ? "match" : "matches"}`;

  return (
    <ListPage>
      {counts && toReview && (
        <SummaryLine
          phones
          items={[
            `${n(toReview.total)} to review`,
            counts.strong > 0 && (
              <SummaryLink link={<Link to="." search={{ best: "strong" }} />}>{n(counts.strong)} Strong</SummaryLink>
            ),
            counts.good > 0 && (
              <SummaryLink link={<Link to="." search={{ best: "good" }} />}>{n(counts.good)} Good</SummaryLink>
            ),
            counts.weak > 0 && (
              <SummaryLink link={<Link to="." search={{ best: "weak" }} />}>{n(counts.weak)} Weak</SummaryLink>
            ),
            counts.lookup_failed > 0 && (
              <SummaryLink link={<Link to="." search={{ best: "failed" }} />}>
                {n(counts.lookup_failed)} didn't answer
              </SummaryLink>
            ),
          ]}
        />
      )}
      <PageActions>
        <Button
          icon="search"
          onClick={() => setFinding(true)}
          disabledReason={running ? "A Link search is running" : undefined}
        >
          Find missing links…
        </Button>
      </PageActions>
      <FindMissingLinksDialog
        open={finding}
        onOpenChange={setFinding}
        kind="both"
        count={0}
        selection={{ releases: {}, artists: {} }}
      />

      {latest && <LinkSearchCard search={latest} onDidntAnswer={() => update({ best: "failed", view: undefined })} />}
      {latest && latest.state !== "running" ? (
        <LastSearchLine search={latest} />
      ) : (
        previous && <LastSearchLine search={previous} />
      )}

      {!dismissed && strong > 0 && (
        <Notice
          tone="success"
          title={`${n(strong)} ${strong === 1 ? "matches" : "match"} strongly`}
          actions={<Button icon="link" onClick={() => setConfirming(true)}>Link {strongMatches}…</Button>}
        >
          MusicBrainz and Discogs point at each other, the Releases linked to both name the Artist, or a disc ID agrees.
          Linking sets the link and pulls nothing.
        </Notice>
      )}
      <Confirm
        actionIcon="link"
        open={confirming}
        onOpenChange={setConfirming}
        title={`Link ${strongMatches}?`}
        description="Each is linked to its preselected candidate, which keeps the source's document as a Snapshot. Nothing is pulled: every field stays as it is. One that was linked by hand meanwhile, or whose candidate another one has taken, is skipped. They are one change in the history, so Undo takes them all back."
        action={`Link ${n(strong)}`}
        cancel="Cancel"
        onConfirm={() => {
          setConfirming(false);
          actions.linkStrong({ kind: search.kind, source: search.source });
        }}
      />

      <ListToolbar
        quickFilter={
          <QuickFilter
            label="Suggested links to show"
            value={dismissed ? "dismissed" : "review"}
            onValueChange={(view) => update({ view: view === "dismissed" ? "dismissed" : undefined })}
            choices={[
              { value: "review", label: "To review", count: toReview?.total },
              { value: "dismissed", label: "Dismissed", count: dismissedCount },
            ]}
          />
        }
        search={{
          value: search.q ?? "",
          onValueChange: onSearch,
          label: "Filter Suggested links",
          placeholder: "Filter titles, Artists…",
        }}
        filters={filters(search, update, links.data?.counts)}
        onReset={reset}
        columns={
          able
            ? {
                choices: dismissed ? dismissedColumns : reviewColumns,
                hidden: listView.hidden,
                onHiddenChange: listView.setHidden,
              }
            : undefined
        }
        sort={able ? sorting : undefined}
      />

      {dismissed && (
        <Text size="small" muted>
          Each was dismissed as having no match on that source. Later searches skip them unless "Include the dismissed"
          is ticked when one starts. Bringing one back puts it in To review with the candidates it had.
        </Text>
      )}

      <PicksBar count={picked.length} onClear={clear}>
        {dismissed ? (
          <Button icon="undo" onClick={() => void actions.dismiss(picked, false, clear)}>Bring back {n(picked.length)}</Button>
        ) : (
          <Picked links={picked} actions={actions} onDone={clear} />
        )}
      </PicksBar>

      <ListView<SuggestedLink>
        label="Suggested links"
        columns={columns(dismissed, phone, openLink, nameOf)}
        rows={rows}
        getRowId={(link) => String(link.id)}
        current={currentRow(search.link)}
        getRowLabel={objectName}
        actions={(link) => rowActions(link, dismissed, actions, openLink)}
        // What the User hides is the table's columns.
        hiddenColumns={phone ? undefined : listView.hidden}
        sorts={able ? sorts : undefined}
        sort={sorting.value}
        onSortChange={sorting.onValueChange}
        selection={selection}
        onSelectionChange={setSelection}
        loading={links.isPending}
        busy={links.isPlaceholderData}
        error={links.isError ? loadError("the Suggested links", links.error, () => void links.refetch()) : undefined}
        empty={
          settled ? (
            <Empty
              filtered={[search.q, search.kind, search.source, search.best, search.preselected].some((v) => v != null)}
              dismissed={dismissed}
              searched={!!latest}
              running={running}
              onFind={() => setFinding(true)}
              onReset={reset}
            />
          ) : undefined
        }
      />
      {!dismissed && rows.length > 0 && !phone && (
        <Text size="small" muted>
          Link uses the preselected candidate: the Strong one, or the only Good one, when nothing else is linked to it.
          Rows without one say why; open them to choose. Leaving a row changes nothing.
        </Text>
      )}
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
          noun="Suggested links"
        />
      )}

      <LinkSheet
        link={opened}
        actions={actions}
        onClose={() => openLink(undefined)}
        onPrev={open > 0 ? () => openLink(rows[open - 1]) : undefined}
        onNext={open >= 0 && open < rows.length - 1 ? () => openLink(rows[open + 1]) : undefined}
        position={
          opened
            ? `${n((page - 1) * pageSize + open + 1)} of ${n(total)} ${dismissed ? "dismissed" : "to review"}`
            : undefined
        }
      />
    </ListPage>
  );
}

function filters(
  search: LinksSearch,
  update: (patch: Partial<LinksSearch>) => void,
  counts: SuggestedLinkCounts | undefined,
): ListFilter[] {
  return [
    {
      id: "kind",
      type: "single",
      label: "Kind",
      options: [
        { value: "release", label: "Releases" },
        { value: "artist", label: "Artists" },
      ],
      value: search.kind,
      onValueChange: (kind) => update({ kind: kind as LinksSearch["kind"] }),
    },
    {
      id: "source",
      type: "single",
      label: "Looking in",
      options: [
        { value: "musicbrainz", label: "MusicBrainz" },
        { value: "discogs", label: "Discogs" },
      ],
      value: search.source,
      onValueChange: (source) => update({ source: source as LinksSearch["source"] }),
    },
    {
      id: "best",
      type: "single",
      label: "Best candidate",
      options: [
        { value: "strong", label: "Strong", count: counts?.strong },
        { value: "good", label: "Good", count: counts?.good },
        { value: "weak", label: "Weak", count: counts?.weak },
        { value: "elsewhere", label: "Linked to another Release or Artist", count: counts?.linked_elsewhere },
        { value: "failed", label: "The source didn't answer", count: counts?.lookup_failed },
      ],
      value: search.best,
      onValueChange: (best) => update({ best: best as Best | undefined }),
    },
    {
      id: "preselected",
      type: "single",
      label: "Preselected",
      options: [
        { value: "true", label: "Has a preselected candidate", count: counts?.preselected },
        { value: "false", label: "Needs choosing", count: counts?.not_preselected },
      ],
      value: search.preselected == null ? undefined : String(search.preselected),
      onValueChange: (value) => update({ preselected: value == null ? undefined : value === "true" }),
    },
  ];
}

/** What to do with the picked ones to review. */
function Picked({
  links,
  actions,
  onDone,
}: {
  links: SuggestedLink[];
  actions: ReturnType<typeof useLinkActions>;
  onDone: () => void;
}) {
  const preselected = links.filter((link) => link.preselected).length;
  const without = links.length - preselected;
  return (
    <>
      {without > 0 && (
        <Text size="small">
          {without === 1 ? "1 has no preselected candidate" : `${n(without)} have no preselected candidate`}
        </Text>
      )}
      <Button icon="link" disabled={preselected === 0 || actions.busy} onClick={() => void actions.linkPicked(links, onDone)}>
        {preselected > 0 ? `Link ${n(preselected)} preselected` : "Nothing preselected to link"}
      </Button>
      <Button icon="close" onClick={() => void actions.dismiss(links, true, onDone)}>Dismiss {n(links.length)}</Button>
    </>
  );
}

function Empty({
  filtered,
  dismissed,
  searched,
  running,
  onFind,
  onReset,
}: {
  filtered: boolean;
  dismissed: boolean;
  searched: boolean;
  running: boolean;
  onFind: () => void;
  onReset: () => void;
}) {
  if (filtered) {
    return (
      <EmptyState
        icon={SearchX}
        title="None match"
        actions={
          <Button icon="reset" onClick={onReset}>Reset filters</Button>
        }
      >
        No Suggested links match what you're filtering for.
      </EmptyState>
    );
  }
  if (dismissed) {
    return (
      <EmptyState icon={CircleCheck} title="Nothing dismissed">
        A Suggested link dismissed as having no match shows here, with who dismissed it and when.
      </EmptyState>
    );
  }
  if (running) {
    return (
      <EmptyState icon={Link2} title="Nothing found yet">
        What the running Link search finds appears here as it goes.
      </EmptyState>
    );
  }
  if (!searched) {
    return (
      <EmptyState
        icon={Link2}
        title="No Link search yet"
        actions={
          <Button variant="primary" icon="search" onClick={onFind}>
            Find missing links…
          </Button>
        }
      >
        A Link search finds, for the Releases and Artists linked to one of MusicBrainz and Discogs, their entry in the
        other. Start one here, or from the Releases or Artists list's picks. It links nothing by itself.
      </EmptyState>
    );
  }
  return (
    <EmptyState
      icon={CircleCheck}
      title="Nothing to review"
      actions={
        <Button icon="search" onClick={onFind}>Find missing links…</Button>
      }
    >
      Everything the Link searches found is linked or dismissed.
    </EmptyState>
  );
}

/** Under its name: the Release's credit, year, label and number. */
function itemDetail(link: SuggestedLink): ReactNode {
  if (!link.release) return "Artist";
  const { artist_credit, date, label, catalogue_number } = link.release;
  return (
    <FactsLine
      parts={[
        artist_credit.display,
        date?.slice(0, 4),
        labelsLine([{ label, number: catalogue_number }]),
      ]}
    />
  );
}

/** On phones a row is its name, over its best candidate or who dismissed it, with the two sources and the strength at its end. */
function columns(
  dismissed: boolean,
  phone: boolean,
  open: (link: SuggestedLink) => void,
  nameOf: NameOf,
): ListColumn<SuggestedLink>[] {
  return [
    {
      id: "item",
      header: "Release or Artist",
      width: "wide",
      phone: "title",
      cell: (link) => (
        <TitleCell
          onOpen={() => open(link)}
          // A phone row has the candidate under the name instead.
          detail={phone ? undefined : itemDetail(link)}
          detailIcon={
            link.kind === "artist" ? { icon: MicVocal, label: "Artist" } : { icon: DiscAlbum, label: "Release" }
          }
        >
          {objectName(link)}
        </TitleCell>
      ),
    },
    {
      id: "source",
      header: "Looking in",
      width: "fit",
      phone: "status",
      cell: (link) => <SourcePair source={link.source} />,
    },
    ...(dismissed
      ? ([
          {
            id: "dismissed",
            header: "Dismissed",
            width: "wide",
            phone: "meta",
            cell: (link) => (
              <TextCell
                detail={`It had ${link.candidates.length === 0 ? "no candidates" : count(link.candidates.length, "candidate", "candidates")}${
                  link.best ? `, the best ${strengthNames[link.best]}` : ""
                }`}
              >
                {link.dismissed_by ? `${nameOf(link.dismissed_by)} · ${at(link.dismissed_by.at)}` : "—"}
              </TextCell>
            ),
          },
        ] satisfies ListColumn<SuggestedLink>[])
      : ([
          { id: "strength", header: "Strength", width: "fit", phone: "status", cell: strengthCell },
          { id: "best", header: "Best candidate", width: "wide", phone: "meta", cell: bestCell },
        ] satisfies ListColumn<SuggestedLink>[])),
    {
      id: "count",
      header: "Candidates",
      width: "fit",
      align: "end",
      cell: (link) => <NumberCell value={link.candidates.length || undefined} />,
    },
  ];
}

function strengthCell(link: SuggestedLink): ReactNode {
  const best = link.candidates[0];
  if (best) return <StatusCell tone={strengthTones[best.strength]}>{strengthNames[best.strength]}</StatusCell>;
  if (link.lookup_failed) return <StatusCell tone="warning">Didn't answer</StatusCell>;
  return <StatusCell tone="neutral">Nothing found</StatusCell>;
}

/** The best candidate, and why it's that, or why it can't be linked. */
function bestCell(link: SuggestedLink): ReactNode {
  const best = link.candidates[0];
  if (!best) {
    return (
      <TextCell detail={link.lookup_failed && `${sourceNames[link.source]}: ${link.lookup_failed}`}>
        Searched {at(link.searched_at)}
      </TextCell>
    );
  }
  const elsewhere = best.linked_to;
  const goods = link.candidates.filter((c) => c.strength === "good").length;
  const why = elsewhere
    ? `Linked to ${link.kind === "release" ? "" : "the Artist "}${elsewhere.name} already: ${link.kind === "release" ? "the same Release twice?" : "one Artist twice?"}`
    : !link.preselected && goods > 1 && best.strength === "good"
      ? `${n(goods)} are Good: open it to choose one`
      : sentence(best.why);
  return (
    <TextCell
      detail={
        <>
          {elsewhere ? <ToneText tone="warning">{why}</ToneText> : why}
          {link.lookup_failed && (
            <>
              {" · "}
              <ToneText tone="warning">{link.lookup_failed}</ToneText>
            </>
          )}
        </>
      }
    >
      {[best.title, candidateFacts(best)].filter(Boolean).join(" · ")}
    </TextCell>
  );
}

function rowActions(
  link: SuggestedLink,
  dismissed: boolean,
  actions: ReturnType<typeof useLinkActions>,
  open: (link: SuggestedLink) => void,
): RowActions {
  const best = link.candidates[0];
  const openIt = () => open(link);
  return {
    action: dismissed
      ? { label: "Bring back", icon: "undo", onSelect: () => void actions.dismiss([link], false) }
      : link.preselected
        ? { label: "Link", icon: "link", onSelect: () => !actions.busy && actions.link(link) }
        : link.kind === "artist" && best?.linked_to
          ? { label: "Merge into…", icon: GitMerge, onSelect: openIt }
          : !best && link.lookup_failed
            ? { label: "Search again", icon: "retry", onSelect: openIt }
            : { label: "Choose…", icon: "check", onSelect: openIt },
    menu: (
      <>
        <MenuItem icon="show" onSelect={openIt}>Open</MenuItem>
        {link.release && (
          <MenuItem icon={DiscAlbum} link={<Link to="/releases/$id" params={{ id: link.release.id }} />}>Open Release</MenuItem>
        )}
        {link.artist && (
          <MenuItem icon={MicVocal} link={<Link to="/artists/$id" params={{ id: link.artist.id }} />}>Open Artist</MenuItem>
        )}
        {!dismissed && (
          <MenuItem icon="close" onSelect={() => void actions.dismiss([link], true)}>
            Dismiss: no match on {sourceNames[link.source]}
          </MenuItem>
        )}
      </>
    ),
  };
}
