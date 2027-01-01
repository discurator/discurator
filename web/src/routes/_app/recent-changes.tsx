// Recent Changes (#541, design "Recent changes"): every Change set the User
// may see, by time, filtered by the names of what changed (#1234), who, how,
// token, what changed and when. A row opens its Change set in a Sheet (`?set=<id>`), so a large
// system run is one row that opens into its Changes.

import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { createFileRoute, useNavigate } from "@tanstack/react-router";
import {
  Button,
  type ColumnChoice,
  DateField,
  EmptyState,
  FilterRange,
  type ListColumn,
  type ListFilter,
  ListPage,
  type ListSort,
  ListToolbar,
  ListView,
  NumberCell,
  OptionList,
  TextCell,
  TitleCell,
  useIsPhone,
  useRowsPerPage,
} from "kumimono";
import {
  DiscAlbum,
  FolderTree,
  History,
  Layers,
  LibraryBig,
  type LucideIcon,
  MapPin,
  MicVocal,
  SearchX,
} from "lucide-react";
import { useCallback } from "react";

import type { ChangeSet, HistoryObject } from "@/client";
import { listChangeSetsOptions, listChangeSetTokensOptions, listUsersOptions } from "@/client/@tanstack/react-query.gen";
import { loadError, Paging } from "@/components/browse/list-parts";
import { How, howIcon, who } from "@/components/history/card";
import {
  feedQuery,
  filtered,
  noFilters,
  type RecentSearch,
  validateSearch,
  type When,
  whenNames,
  whens,
} from "@/components/history/recent";
import { ChangeSetSheet } from "@/components/history/set-sheet";
import { countsLine, fieldName, objectName, objects, partOf, partSections, setTitle, viaNames, when } from "@/components/history/words";
import { SummaryLine } from "@/components/shell/summary-line";
import { useCapability } from "@/lib/capabilities";
import { formatNumber } from "@/lib/format";
import { currentRow, useListView } from "@/lib/list-views";
import { nameKeywords, type NameOf, useUserNames } from "@/lib/user-names";

export const Route = createFileRoute("/_app/recent-changes")({
  staticData: { title: "Recent Changes" },
  validateSearch,
  component: Page,
});

const objectIcons: Record<HistoryObject, LucideIcon> = {
  release: DiscAlbum,
  artist: MicVocal,
  copy: LibraryBig,
  collection: Layers,
  location: MapPin,
  media_library: FolderTree,
};

/** "4 Changes", or with a filter on, "1 Change matches" and "4 Changes match". */
function countLine(total: number, filtered: boolean): string {
  const changes = `${formatNumber(total)} ${total === 1 ? "Change" : "Changes"}`;
  return filtered ? `${changes} ${total === 1 ? "matches" : "match"}` : changes;
}

/** What a set changed, under its title: the fields of one Change, else the counts. */
function detail(set: ChangeSet): string {
  if (set.change_count === 1 && set.changes[0]) {
    const change = set.changes[0];
    if (change.action !== "changed") return `${objectName(change.object)} ${change.action === "created" ? "made" : "deleted"}`;
    const names = [
      ...new Set(
        change.fields.map((f) => {
          const part = partOf(f.field);
          if (!part) return fieldName(change.object, f.field);
          return partSections[part[0]] ?? part[0];
        }),
      ),
    ];
    const shown = names.slice(0, 4).join(", ") + (names.length > 4 ? ` and ${names.length - 4} more` : "");
    return `${objectName(change.object)} · ${shown}`;
  }
  return countsLine(set.counts);
}

/** Whether it undid a change, or was undone, before `detail`. */
function state(set: ChangeSet): string[] {
  return [set.undoes != null && "An undo", set.undone_by.length > 0 && "Undone"].filter((word) => word !== false);
}

/** The columns the Columns menu offers, in order. */
const columnChoices: ColumnChoice[] = [
  { id: "when", label: "When" },
  { id: "who", label: "Who" },
  { id: "how", label: "How" },
  { id: "what", label: "What changed", alwaysShown: true },
  { id: "count", label: "Changes" },
];

const sorts: ListSort[] = [
  { id: "desc", label: "Newest first", column: "when", direction: "descending" },
  { id: "asc", label: "Oldest first", column: "when", direction: "ascending" },
];

/** On phones a row is what changed, over when, who and how. */
function columns(openSet: (id: number) => void, nameOf: NameOf): ListColumn<ChangeSet>[] {
  return [
    {
      id: "when",
      header: "When",
      width: "fit",
      phone: "meta",
      cell: (set) => <TextCell>{when(set.made_at)}</TextCell>,
    },
    {
      id: "who",
      header: "Who",
      width: "fit",
      phone: "meta",
      cell: (set) => <TextCell>{who(set, nameOf)}</TextCell>,
    },
    {
      id: "how",
      header: "How",
      width: "auto",
      phone: "meta",
      cell: (set) => (
        <TextCell icon={{ icon: howIcon(set) }}>
          <How set={set} />
        </TextCell>
      ),
    },
    {
      id: "what",
      header: "What changed",
      width: "wide",
      phone: "title",
      cell: (set) => (
        <TitleCell
          onOpen={() => openSet(set.id)}
          detail={[...state(set), detail(set)].join(" · ")}
          detailIcon={{ icon: objectIcons[set.changes[0]?.object ?? "release"] }}
        >
          {setTitle(set)}
        </TitleCell>
      ),
    },
    {
      id: "count",
      header: "Changes",
      width: "fit",
      align: "end",
      cell: (set) => <NumberCell value={set.change_count} />,
    },
  ];
}

const vias = ["web", "token", "mcp", "device", "system"] as const;

function Page() {
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const phone = useIsPhone();
  // What an older server doesn't know: the text, the order and the User's columns.
  const able = useCapability("change_set_search");
  const listView = useListView("recent_changes");
  const limit = useRowsPerPage(search.size ?? listView.pageSize);
  const page = search.page ?? 1;

  const update = useCallback(
    (patch: Partial<RecentSearch>) => void navigate({ search: (prev) => ({ ...prev, page: undefined, ...patch }), replace: "q" in patch }),
    [navigate],
  );
  const openSet = useCallback(
    (id: number | undefined) => void navigate({ search: (prev) => ({ ...prev, set: id }) }),
    [navigate],
  );

  const list = useQuery({ ...listChangeSetsOptions({ query: feedQuery(search, limit) }), placeholderData: keepPreviousData });
  const users = useQuery(listUsersOptions()).data ?? [];
  const { nameOf, byName } = useUserNames();
  const tokens = useQuery(listChangeSetTokensOptions()).data ?? [];

  const filters: ListFilter[] = [
    {
      id: "user",
      type: "single",
      label: "Who",
      options: byName(users).map((u) => ({ value: String(u.id), label: nameOf(u), keywords: nameKeywords(u) })),
      value: search.user ? String(search.user) : undefined,
      onValueChange: (value) => update({ user: value ? Number(value) : undefined }),
    },
    {
      id: "via",
      type: "single",
      label: "How",
      options: vias.map((via) => ({ value: via, label: via === "system" ? "Discurator itself" : viaNames[via] })),
      value: search.via,
      onValueChange: (value) => update({ via: value as RecentSearch["via"] }),
    },
    {
      id: "token",
      type: "single",
      label: "Token",
      options: tokens.map((t) => ({
        value: String(t.id),
        label: t.name,
        detail: [t.user && nameOf(t.user), t.revoked ? "revoked" : ""].filter(Boolean).join(" · "),
      })),
      value: search.token ? String(search.token) : undefined,
      onValueChange: (value) => update({ token: value ? Number(value) : undefined }),
      empty: "No token has changed anything you can filter by.",
    },
    {
      id: "object",
      type: "single",
      label: "What changed",
      options: objects.map((o) => ({ value: o, label: objectName(o, 2) })),
      value: search.object,
      onValueChange: (value) => update({ object: value as HistoryObject | undefined }),
    },
    {
      id: "when",
      type: "custom",
      label: "When",
      picked: search.when
        ? [whenNames[search.when]]
        : search.since || search.until
          ? [[search.since ?? "…", search.until ?? "…"].join(" to ")]
          : [],
      onClear: () => update({ when: undefined, since: undefined, until: undefined }),
      children: (
        <>
          <OptionList
            type="single"
            label="When"
            options={whens.map((w) => ({ value: w, label: whenNames[w] }))}
            value={search.when}
            onValueChange={(value) => update({ when: value as When | undefined, since: undefined, until: undefined })}
          />
          <FilterRange
            from={
              <DateField
                label="From"
                value={search.since ?? ""}
                onValueChange={(day) => update({ when: undefined, since: day || undefined })}
              />
            }
            to={
              <DateField
                label="To"
                value={search.until ?? ""}
                onValueChange={(day) => update({ when: undefined, until: day || undefined })}
              />
            }
          />
        </>
      ),
    },
  ];

  const sorting = {
    sorts,
    value: search.order ?? "desc",
    onValueChange: (order: string) => update({ order: order === "asc" ? "asc" : undefined }),
  };

  const total = list.data?.total;
  const rows = list.data?.change_sets ?? [];

  return (
    <ListPage>
      {total != null && (
        <SummaryLine
          items={[countLine(total, filtered(search))]}
          phones
        />
      )}
      <ListToolbar
        search={
          able
            ? {
                value: search.q ?? "",
                onValueChange: (q) => update({ q: q.trim() || undefined }),
                label: "Filter Recent Changes",
                placeholder: "Filter titles, names…",
              }
            : undefined
        }
        filters={filters}
        onReset={() => update(noFilters)}
        columns={
          able ? { choices: columnChoices, hidden: listView.hidden, onHiddenChange: listView.setHidden } : undefined
        }
        sort={able ? sorting : undefined}
      />
      <ListView<ChangeSet>
        label="Recent Changes"
        columns={columns(openSet, nameOf)}
        rows={rows}
        getRowId={(set) => String(set.id)}
        current={currentRow(search.set)}
        // What the User hides is the table's columns.
        hiddenColumns={phone ? undefined : listView.hidden}
        sorts={able ? sorts : undefined}
        sort={sorting.value}
        onSortChange={sorting.onValueChange}
        loading={list.isPending}
        busy={list.isPlaceholderData}
        error={list.isError ? loadError("the Changes", list.error, () => void list.refetch()) : undefined}
        empty={
          filtered(search) ? (
            <EmptyState
              icon={SearchX}
              title="No Changes match"
              actions={<Button icon="reset" onClick={() => update(noFilters)}>Reset filters</Button>}
            >
              Nothing matches these filters. Remove a filter, or reset them.
            </EmptyState>
          ) : (
            <EmptyState icon={History} title="No Changes yet">
              Every edit to a Release, Artist, Copy, Collection, Location or Media library shows here: who made it, how,
              and what it changed.
            </EmptyState>
          )
        }
      />
      {rows.length > 0 && (
        <Paging
          page={page}
          total={list.data!.total}
          limit={limit}
          noun="Changes"
          onPage={(to) => void navigate({ search: (prev) => ({ ...prev, page: to }) })}
          onPageSize={(size) => {
            if (able) listView.setPageSize(size);
            update({ size: able ? undefined : size });
          }}
        />
      )}
      <ChangeSetSheet id={search.set} onClose={() => openSet(undefined)} />
    </ListPage>
  );
}
