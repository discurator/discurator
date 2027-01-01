// Browse › Releases' filters as Kumimono `ListToolbar` sections (#1067):
// those of the Copies that a Release has (`filter-sections.tsx`), and its
// own. Packaging, release status and Comes with (#878, ADR 0020) each have
// "Not set" (or "Nothing") as a choice, and each choice's count from the
// Release summary.

import type { ListFilter } from "kumimono";

import type { ReleaseListSummary } from "@/client";
import type { useCollections } from "@/lib/catalogue";
import { packagingNames, partNames, statusNames } from "@/lib/packaging";
import type { Scope } from "@/lib/scope";
import type { NameOf } from "@/lib/user-names";

import {
  collectionFilter,
  formatFilter,
  genreFilter,
  holdingsFilter,
  releaseTypeFilter,
  within,
  yearFilter,
  yesNoFilter,
} from "./filter-sections";
import { comesWithChoices, packagingChoices, type ReleasesSearch, statusChoices } from "./release-search";

const NOT_SET = "Not set";
const linked = { yes: "Linked", no: "Not linked" };

export function releaseFilters({
  search,
  update,
  scope,
  summary,
  collections,
  nameOf,
}: {
  search: ReleasesSearch;
  update: (patch: Partial<ReleasesSearch>) => void;
  scope: Scope;
  summary?: ReleaseListSummary;
  collections: ReturnType<typeof useCollections>;
  nameOf: NameOf;
}): ListFilter[] {
  return [
    ...(scope === "all" ? [collectionFilter({ search, update, collections, nameOf })] : []),
    yesNoFilter(
      "ripped",
      "Rip state",
      { yes: "With a Copy ripped", no: "Without a Copy ripped" },
      search.ripped,
      (ripped) => update({ ripped }),
    ),
    holdingsFilter({ search, update }),
    yesNoFilter("musicbrainz", "MusicBrainz", linked, search.musicbrainz, (musicbrainz) => update({ musicbrainz })),
    yesNoFilter("discogs", "Discogs", linked, search.discogs, (discogs) => update({ discogs })),
    formatFilter({ search, update }),
    releaseTypeFilter({ search, update }),
    packagingFilter(search, update, summary),
    statusFilter(search, update, summary),
    comesWithFilter(search, update, summary),
    genreFilter({ search, update, summary }),
    yearFilter({ search, update, summary }),
  ];
}

type Update = (patch: Partial<ReleasesSearch>) => void;

function packagingFilter(search: ReleasesSearch, update: Update, summary?: ReleaseListSummary): ListFilter {
  const counts = new Map((summary?.packagings ?? []).map((c) => [c.packaging ?? "not_set", c.count]));
  // Those the summary counts, the most first, then the rest; Not set last.
  const choices = [...packagingChoices].sort((a, b) => {
    if (a === "not_set" || b === "not_set") return a === "not_set" ? 1 : -1;
    return (counts.get(b) ?? 0) - (counts.get(a) ?? 0);
  });
  return {
    id: "packaging",
    type: "multiple",
    label: "Packaging",
    options: choices.map((value) => ({
      value,
      label: value === "not_set" ? NOT_SET : packagingNames[value],
      count: counts.get(value),
    })),
    value: search.packaging ?? [],
    onValueChange: (value) => update({ packaging: within(packagingChoices, value) }),
    empty: "No Packaging has that name.",
  };
}

function statusFilter(search: ReleasesSearch, update: Update, summary?: ReleaseListSummary): ListFilter {
  const counts = new Map((summary?.statuses ?? []).map((c) => [c.status ?? "not_set", c.count]));
  return {
    id: "status",
    type: "multiple",
    label: "Release status",
    options: statusChoices.map((value) => ({
      value,
      label: value === "not_set" ? NOT_SET : statusNames[value],
      count: counts.get(value),
    })),
    value: search.status ?? [],
    onValueChange: (value) => update({ status: within(statusChoices, value) }),
  };
}

function comesWithFilter(search: ReleasesSearch, update: Update, summary?: ReleaseListSummary): ListFilter {
  const counts = new Map((summary?.comes_with ?? []).map((c) => [c.part ?? "nothing", c.count]));
  return {
    id: "comes_with",
    type: "multiple",
    label: "Comes with",
    options: comesWithChoices.map((value) => ({
      value,
      label: value === "nothing" ? "Nothing" : partNames[value],
      count: counts.get(value),
    })),
    value: search.comes_with ?? [],
    onValueChange: (value) => update({ comes_with: within(comesWithChoices, value) }),
  };
}
