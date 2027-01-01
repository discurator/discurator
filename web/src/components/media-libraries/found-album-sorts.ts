// How a library's Found albums sort, and the columns the User may hide
// (#1236). What an album doesn't have (a log, a Release) comes last either
// way: the server sorts.

import type { ColumnChoice, ListSort } from "kumimono";

import type { FoundAlbumSort } from "@/client";
import { kitSorts } from "@/components/browse/list-parts";
import type { SortOptions } from "@/components/browse/sort";

import type { ScanView } from "./scan-search";

/** The last column: what confirming would do, or on Confirmed what it did. */
export function proposalHeader(view: ScanView): string {
  return view === "confirmed" ? "Copy" : "Proposal";
}

export function foundAlbumSorts(view: ScanView): SortOptions<FoundAlbumSort> {
  const proposal = proposalHeader(view);
  return {
    options: [
      { sort: "folder", order: "asc", label: "Folder, A–Z" },
      { sort: "folder", order: "desc", label: "Folder, Z–A" },
      { sort: "log", order: "asc", label: "Log, A–Z" },
      { sort: "log", order: "desc", label: "Log, Z–A" },
      { sort: "strength", order: "desc", label: "Match, strongest first" },
      { sort: "strength", order: "asc", label: "Match, weakest first" },
      { sort: "release", order: "asc", label: "Release, A–Z" },
      { sort: "release", order: "desc", label: "Release, Z–A" },
      { sort: "copy", order: "asc", label: `${proposal}, files of a Copy first` },
      { sort: "copy", order: "desc", label: `${proposal}, Holding only first` },
    ],
    initial: { sort: "folder", order: "asc" },
  };
}

/** The same, as the Kit takes them. */
export function foundAlbumListSorts(view: ScanView): ListSort[] {
  return kitSorts(
    foundAlbumSorts(view),
    { folder: "album", log: "log", strength: "strength", release: "match", copy: "proposal" },
    false,
  );
}

export function foundAlbumColumns(view: ScanView): ColumnChoice[] {
  return [
    { id: "album", label: "Found album", alwaysShown: true },
    { id: "log", label: "Log" },
    { id: "strength", label: "Match" },
    { id: "match", label: "Release" },
    { id: "proposal", label: proposalHeader(view) },
  ];
}
