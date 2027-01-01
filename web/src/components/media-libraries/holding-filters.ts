// The Holdings list's filters (#502), behind the list toolbar's one Filters
// button as every list's are. Each yes-or-no filter is a section of its own,
// as Releases' MusicBrainz and Discogs are, since the server ANDs its
// filters; a section of several values (Verdict, Format, Collection) holds
// for any of them.

import type { ListFilter } from "kumimono";

import type { Verdict } from "@/client";
import { within, yesNoFilter } from "@/components/browse/filter-sections";
import { ripStateNames } from "@/components/browse/rips";
import type { useCollections } from "@/lib/catalogue";
import { nameKeywords, type NameOf } from "@/lib/user-names";

import { holdingFormatNames, holdingFormats, type HoldingsSearch, mirrorStateNames, mirrorStates } from "./holding-search";

export type HoldingsPatch = Partial<HoldingsSearch>;

const verdicts: readonly Verdict[] = ["accurate", "secure", "suspect"];

export function holdingFilters(
  search: HoldingsSearch,
  update: (patch: HoldingsPatch) => void,
  collections: ReturnType<typeof useCollections>,
  /** The library is a Mirror. */
  mirror: boolean,
  nameOf: NameOf,
): ListFilter[] {
  type YesNo = "tags_differ" | "paths_out_of_date" | "unripped" | "lossless" | "holding_only" | "unwritable";
  const yesNo = (key: YesNo, label: string, yes: string, no: string) =>
    yesNoFilter(key, label, { yes, no }, search[key], (value) => update({ [key]: value }));
  const state: ListFilter = {
    id: "mirror",
    type: "single",
    label: "Mirror",
    options: mirrorStates.map((value) => ({ value, label: mirrorStateNames[value] })),
    value: search.mirror,
    onValueChange: (value) => update({ mirror: mirrorStates.find((one) => one === value) }),
  };
  return [
    ...(mirror ? [state] : []),
    yesNo("tags_differ", "Tags", "Tags differ", "Tags as the Release's"),
    yesNo("paths_out_of_date", "Paths", "Paths out of date", "Paths up to date"),
    {
      id: "verdict",
      type: "multiple",
      label: "Verdict",
      options: verdicts.map((v) => ({ value: v, label: ripStateNames[v] })),
      value: search.verdict ?? [],
      onValueChange: (value) => update({ verdict: within(verdicts, value) }),
    },
    yesNo("unripped", "Rip", "No Rip", "With a Rip"),
    {
      // Only the one answer: a check found the files can't be verified
      // (ADR 0011). Its opposite, "not found so", isn't worth a choice.
      id: "not_verified",
      type: "single",
      label: "Verification",
      options: [{ value: "true", label: "Not verified" }],
      value: search.not_verified ? "true" : undefined,
      onValueChange: (value) => update({ not_verified: value ? true : undefined }),
    },
    {
      id: "format",
      type: "multiple",
      label: "Format",
      options: holdingFormats.map((f) => ({ value: f, label: holdingFormatNames[f] })),
      value: search.format ?? [],
      onValueChange: (value) => update({ format: within(holdingFormats, value) }),
    },
    yesNo("lossless", "Quality", "Lossless", "Lossy"),
    yesNo("holding_only", "Copy", "Holding only", "With a Copy"),
    yesNo("unwritable", "Permissions", "Files the Agent can't write", "Every file writable"),
    {
      id: "collection",
      type: "multiple",
      label: "Collection",
      options: (collections.data ?? []).map((c) => ({
        value: String(c.id),
        label: c.name,
        detail: nameOf(c.owner),
        keywords: nameKeywords(c.owner),
      })),
      value: (search.collection ?? []).map(String),
      onValueChange: (value) => update({ collection: value.map(Number) }),
      empty: "No Collection has that name.",
    },
  ];
}
