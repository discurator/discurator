// What the lists of work share (#1233): Jobs, Bulk jobs and Transfers have
// the same filter field, the same three Filters and the same sort, by time,
// meaning the same on each (`work_filters.rs`). Each has its state in its
// URL, under the same names.

import type { ListFilter, ListSort, SearchFieldProps } from "kumimono";

import type { Agent, MediaLibrary, SortOrder, StartedBy } from "@/client";
import { within } from "@/components/browse/filter-sections";
import { useCapability } from "@/lib/capabilities";

export type WorkSearch = {
  /** Text in what the work is about: a folder, a title or a Media library's name. */
  q?: string;
  library?: number;
  agent?: number;
  started_by?: StartedBy[];
  /** By time. The newest first if left out. */
  order?: SortOrder;
};

const startedByNames: Record<StartedBy, string> = {
  user: "A User",
  schedule: "A schedule",
  server: "Discurator",
};

const everyStarter: readonly StartedBy[] = ["user", "schedule", "server"];

/** Who can start a Transfer: no schedule does. */
export const transferStarters: readonly StartedBy[] = ["user", "server"];

/** The longest text a URL's filter keeps. */
const longestText = 200;

function id(raw: unknown): number | undefined {
  const parsed = Number(raw);
  return Number.isInteger(parsed) && parsed > 0 ? parsed : undefined;
}

/** What of a URL's search the lists of work share. */
export function validateWorkSearch(
  raw: Record<string, unknown>,
  starters: readonly StartedBy[] = everyStarter,
): WorkSearch {
  // A text of digits alone comes out of a URL as a number: "1999".
  const q = typeof raw.q === "string" || typeof raw.q === "number" ? String(raw.q).slice(0, longestText) : "";
  const startedBy = within(starters, [raw.started_by].flat().map(String));
  return {
    q: q || undefined,
    library: id(raw.library),
    agent: id(raw.agent),
    started_by: startedBy.length ? startedBy : undefined,
    // The newest first goes without saying.
    order: raw.order === "asc" ? "asc" : undefined,
  };
}

/** The lists' filters, as each one's API takes them. */
export function workQuery({ q, library, agent, started_by }: WorkSearch) {
  return { q, media_library_id: library, agent_id: agent, started_by };
}

/** With no filter set. The sort isn't one. */
export const noWorkFilters = {
  q: undefined,
  library: undefined,
  agent: undefined,
  started_by: undefined,
} satisfies WorkSearch;

export function isWorkFiltered({ q, library, agent, started_by }: WorkSearch): boolean {
  return !!q || library != null || agent != null || !!started_by?.length;
}

/** By time, on the header of the list's Started column. */
const timeSorts: ListSort[] = [
  { id: "desc", label: "Newest first", column: "started", direction: "descending" },
  { id: "asc", label: "Oldest first", column: "started", direction: "ascending" },
];

/**
 * A list of work's filter field, Filters and sorts, for its `ListToolbar` and
 * `ListView`. A server without them (`work_list_filters`) has only the
 * filters that its lists have always had.
 */
export function useWorkFilters({
  what,
  search,
  update,
  libraries,
  agents,
  starters = everyStarter,
}: {
  /** What the list lists: "Transfers". */
  what: string;
  search: WorkSearch;
  update: (patch: WorkSearch) => void;
  libraries: Map<number, MediaLibrary>;
  agents: Map<number, Agent>;
  starters?: readonly StartedBy[];
}): {
  field: SearchFieldProps | undefined;
  filters: ListFilter[];
  sorting: { sorts: ListSort[]; value: string; onValueChange: (sort: string) => void } | undefined;
} {
  const able = useCapability("work_list_filters");
  const byId = (label: string, key: "library" | "agent", all: Map<number, { id: number; name: string }>): ListFilter => ({
    id: key,
    type: "single",
    label,
    options: [...all.values()].map((one) => ({ value: String(one.id), label: one.name })),
    value: search[key] != null ? String(search[key]) : undefined,
    onValueChange: (picked) => update({ [key]: picked == null ? undefined : Number(picked) }),
  });
  const library = byId("Media library", "library", libraries);
  if (!able) return { field: undefined, filters: [library], sorting: undefined };
  return {
    field: {
      value: search.q ?? "",
      onValueChange: (q) => update({ q: q.trim() || undefined }),
      label: `Filter ${what}`,
      placeholder: "Filter folders, titles, Media libraries…",
    },
    filters: [
      library,
      byId("Agent", "agent", agents),
      {
        id: "started_by",
        type: "multiple",
        label: "Started by",
        options: starters.map((by) => ({ value: by, label: startedByNames[by] })),
        value: search.started_by ?? [],
        onValueChange: (picked) => {
          const by = within(starters, picked);
          update({ started_by: by.length ? by : undefined });
        },
      },
    ],
    sorting: {
      sorts: timeSorts,
      value: search.order ?? "desc",
      onValueChange: (order) => update({ order: order === "asc" ? "asc" : undefined }),
    },
  };
}
