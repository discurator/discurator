// A Media library's Holdings (#502) as Kumimono `ListView` columns: a table
// on desktops and phone rows on phones. A row opens the Holding's Sheet; its
// menu opens the Release, and the Copy its own Sheet.
//
// Phone rows: the title, and under it the Artist credit, the year, the
// formats and the size; and at the right the Verdict and what's to do to its files.

import { Link } from "@tanstack/react-router";
import {
  Badge,
  type ColumnChoice,
  EmptyValue,
  type ListColumn,
  NumberCell,
  Stack,
  StatusCell,
  TagsCell,
  TextCell,
  TextLink,
  TitleCell,
} from "kumimono";
import { Archive, Clock, TriangleAlert } from "lucide-react";

import type { HoldingListItem, HoldingSort, HoldingStanding, WaitsFor } from "@/client";
import type { SortOptions } from "@/components/browse/sort";
import { CreditName, TextName, yearOf } from "@/components/catalogue/names";
import { VerdictStatus } from "@/components/catalogue/verdicts";
import { copyLink } from "@/components/copy/open";
import { bytes, clock, formatNumber, sentence } from "@/lib/format";

import { holdingFormatName, type HoldingsSearch, mirrorStateNames } from "./holding-search";

export const holdingSorts: SortOptions<HoldingSort> = {
  options: [
    { sort: "folder", order: "asc", label: "Folder, A–Z" },
    { sort: "folder", order: "desc", label: "Folder, Z–A" },
    { sort: "title", order: "asc", label: "Title, A–Z" },
    { sort: "title", order: "desc", label: "Title, Z–A" },
    { sort: "album_artist", order: "asc", label: "Album artist, A–Z" },
    { sort: "album_artist", order: "desc", label: "Album artist, Z–A" },
    { sort: "year", order: "desc", label: "Year, newest first" },
    { sort: "year", order: "asc", label: "Year, oldest first" },
    { sort: "size", order: "desc", label: "Size, largest first" },
    { sort: "size", order: "asc", label: "Size, smallest first" },
    { sort: "created_at", order: "desc", label: "Added, newest first" },
    { sort: "created_at", order: "asc", label: "Added, oldest first" },
    { sort: "verdict", order: "desc", label: "Verdict, best first" },
    { sort: "verdict", order: "asc", label: "Verdict, worst first" },
    // By what is to be done: files the Agent can't write, Tags differ, Paths
    // out of date, then jobs waiting. Nothing to do is last either way.
    { sort: "file_state", order: "desc", label: "Files, most pressing first" },
    { sort: "file_state", order: "asc", label: "Files, least pressing first" },
  ],
  initial: { sort: "folder", order: "asc" },
};

/** By what a Mirror's Holdings don't show: their source's say it. */
const notInMirrors: readonly (HoldingSort | undefined)[] = ["verdict", "file_state"];

export const mirrorSorts: SortOptions<HoldingSort> = {
  ...holdingSorts,
  options: holdingSorts.options.filter((option) => !notInMirrors.includes(option.sort)),
};

/** `search` as a Mirror takes it: a sort remembered from another library may be one it doesn't have. */
export function mirrorSearch(search: HoldingsSearch): HoldingsSearch {
  return notInMirrors.includes(search.sort) ? { ...search, sort: undefined, order: undefined } : search;
}

/** The columns the Columns menu offers, in order. */
export const holdingColumnChoices: ColumnChoice[] = [
  { id: "title", label: "Release · Artist", alwaysShown: true },
  { id: "year", label: "Year" },
  { id: "folder", label: "Folder" },
  { id: "formats", label: "Formats" },
  { id: "size", label: "Size" },
  { id: "verdict", label: "Verdict" },
  { id: "files", label: "Files" },
  { id: "copy", label: "Copy" },
];

/** A Mirror's (#1200): its files are its source's, which says the rest of them. */
export const mirrorColumnChoices: ColumnChoice[] = [
  { id: "title", label: "Title", alwaysShown: true },
  { id: "year", label: "Year" },
  { id: "file_count", label: "Files" },
  { id: "mirror", label: "Mirror" },
];

/** The column whose header offers each of the Holdings' sorts. */
export const holdingSortColumns: Partial<Record<HoldingSort, string>> = {
  title: "title",
  album_artist: "title",
  year: "year",
  folder: "folder",
  size: "size",
  verdict: "verdict",
  file_state: "files",
};

export const mirrorSortColumns: Partial<Record<HoldingSort, string>> = {
  title: "title",
  album_artist: "title",
  folder: "title",
  year: "year",
  size: "file_count",
};

/** Its track files by format: "12 FLAC", and "2 kept as is" dashed. */
function formatTags(holding: HoldingListItem) {
  return holding.formats.map(({ format, files }) =>
    format === "kept_as_is"
      ? {
          label: `${formatNumber(files)} kept as is`,
          missing: "tracked and renamed, never retagged",
          mono: true,
        }
      : { label: `${formatNumber(files)} ${holdingFormatName(format)}`, mono: true },
  );
}

/** Its Verdict, or that a check found it can't be verified, or that no Rip of some Medium is known. */
function HoldingVerdict({ holding }: { holding: HoldingListItem }) {
  if (holding.verdict) return <VerdictStatus verdict={holding.verdict} />;
  if (holding.not_verified) return <StatusCell tone="neutral">Not verified</StatusCell>;
  return <EmptyValue>No Rip</EmptyValue>;
}

/** Whether its tags differ and its paths are out of date. */
export function HoldingFlags({ holding }: { holding: Pick<HoldingListItem, "tags_differ" | "paths_out_of_date"> }) {
  return (
    <>
      {holding.tags_differ && (
        <Badge tone="warning" icon={TriangleAlert}>
          Tags differ
        </Badge>
      )}
      {holding.paths_out_of_date && (
        <Badge tone="warning" icon={TriangleAlert}>
          Paths out of date
        </Badge>
      )}
    </>
  );
}

/** What's to do to its files, a line each, the files the Agent can't write, and its jobs still to end. */
function HoldingState({ holding }: { holding: HoldingListItem }) {
  const jobs = holding.pending_job_ids.length;
  const unwritable = holding.unwritable_files;
  return (
    <Stack gap="title">
      {unwritable > 0 && (
        <StatusCell tone="warning">{unwritable === 1 ? "Can't write 1 file" : `Can't write ${formatNumber(unwritable)} files`}</StatusCell>
      )}
      {holding.tags_differ && <StatusCell tone="warning">Tags differ</StatusCell>}
      {holding.paths_out_of_date && <StatusCell tone="warning">Paths out of date</StatusCell>}
      {jobs > 0 && (
        <StatusCell tone="info" running>
          {jobs === 1 ? "1 Job" : `${jobs} Jobs`}
        </StatusCell>
      )}
    </Stack>
  );
}

const waits: Record<Exclude<WaitsFor, "retry">, string> = {
  turn: "Waits its turn",
  job: "On its way",
  agent: "An Agent is offline",
  source: "Its source is changing it",
  admin: "Waits for an Administrator",
  hours: "Waits for its hours",
};

/** What a Holding that is behind waits for; for one that failed why, if that's short enough for its column. */
function waitingFor({ waits_for, error, next_try_at }: HoldingStanding, phone: boolean): string | undefined {
  if (waits_for !== "retry") return waits_for ? waits[waits_for] : undefined;
  const reason = error?.split(": ").at(-1)?.replace(/ \(os error \d+\)$/, "");
  const why = !phone && reason && reason.length <= 32 ? sentence(reason) : "Couldn't be copied";
  return phone || !next_try_at ? why : `${why}. Next try ${clock(next_try_at)}`;
}

/** In a Mirror: whether its files are as its source's, and what they wait for if not. */
function HoldingFollowing({ holding, phone }: { holding: HoldingListItem; phone: boolean }) {
  if (!holding.following) return <EmptyValue>…</EmptyValue>;
  if (holding.following.kept) {
    return (
      <StatusCell tone="neutral" icon={Archive}>
        {mirrorStateNames.kept}
      </StatusCell>
    );
  }
  return holding.following.in_step ? (
    <StatusCell tone="success">{mirrorStateNames.in_step}</StatusCell>
  ) : (
    <StatusCell tone="neutral" icon={Clock} detail={waitingFor(holding.following, phone)}>
      {mirrorStateNames.behind}
    </StatusCell>
  );
}

/** The Copy its files are, opening the Copy's Sheet; or that it has none. */
function HoldingCopy({ holding }: { holding: HoldingListItem }) {
  if (holding.copy) {
    return (
      <TextCell detail={holding.copy.kind === "digital" ? "Digital" : "Copy"}>
        <TextLink link={<Link {...copyLink(holding.copy.copy_id)} />}>{holding.copy.collection_name}</TextLink>
      </TextCell>
    );
  }
  return <EmptyValue>{holding.holding_only ? "Holding only" : "A Collection you can't see"}</EmptyValue>;
}

function title(open: (holding: HoldingListItem) => void, withCredit: boolean): ListColumn<HoldingListItem> {
  return {
    id: "title",
    header: "Release · Artist",
    width: "wide",
    phone: "title",
    cell: (holding) => (
      <TitleCell
        onOpen={() => open(holding)}
        detail={withCredit ? <CreditName credit={holding.artist_credit} /> : undefined}
      >
        <TextName text={holding.title} />
      </TitleCell>
    ),
  };
}

function desktopColumns(open: (holding: HoldingListItem) => void): ListColumn<HoldingListItem>[] {
  return [
    title(open, true),
    {
      id: "year",
      header: "Year",
      width: "fit",
      align: "end",
      cell: (holding) => <NumberCell value={yearOf(holding.date)} />,
    },
    { id: "folder", header: "Folder", width: "wide", cell: (holding) => <TextCell mono>{holding.folder}</TextCell> },
    { id: "formats", header: "Formats", width: "fit", cell: (holding) => <TagsCell tags={formatTags(holding)} max={2} /> },
    {
      id: "size",
      header: "Size",
      width: "fit",
      align: "end",
      cell: (holding) => <NumberCell value={bytes(holding.size)} />,
    },
    { id: "verdict", header: "Verdict", width: "fit", cell: (holding) => <HoldingVerdict holding={holding} /> },
    {
      id: "files",
      header: "Files",
      width: "fit",
      cell: (holding) => <HoldingState holding={holding} />,
    },
    { id: "copy", header: "Copy", width: "fit", cell: (holding) => <HoldingCopy holding={holding} /> },
  ];
}

function phoneColumns(open: (holding: HoldingListItem) => void): ListColumn<HoldingListItem>[] {
  return [
    title(open, false),
    {
      id: "line",
      header: "Artist, year, formats and size",
      phone: "meta",
      // Plain text, so that the Kit cuts a long line short of the status, with
      // all of it in a tooltip (Kumimono 0.5.1).
      cell: (holding) =>
        [holding.artist_credit.display, yearOf(holding.date), ...formatTags(holding).map((tag) => tag.label), bytes(holding.size)]
          .filter(Boolean)
          .join(" · "),
    },
    {
      id: "verdict",
      header: "Verdict",
      phone: "status",
      // A Verdict only: a phone's line is too short to say what isn't ripped.
      cell: (holding) => (holding.verdict ? <HoldingVerdict holding={holding} /> : null),
    },
    {
      id: "files",
      header: "Files",
      phone: "status",
      // The files the Agent can't write first: its jobs on them would fail.
      cell: (holding) =>
        holding.unwritable_files > 0 ? (
          <StatusCell tone="warning">Can't write files</StatusCell>
        ) : holding.tags_differ || holding.paths_out_of_date ? (
          <StatusCell tone="warning">
            {!holding.paths_out_of_date ? "Tags differ" : holding.tags_differ ? "Tags and paths" : "Paths out of date"}
          </StatusCell>
        ) : null,
    },
  ];
}

function filesCount(holding: HoldingListItem): string {
  const files = holding.track_files + holding.extra_files;
  return `${formatNumber(files)} ${files === 1 ? "file" : "files"}`;
}

/** A Mirror's columns, and on phones its lines: what each Holding is, and whether it's as its source's. */
function mirrorColumns(phone: boolean, open: (holding: HoldingListItem) => void): ListColumn<HoldingListItem>[] {
  const state: ListColumn<HoldingListItem> = {
    id: "mirror",
    header: "Mirror",
    width: "fit",
    phone: "status",
    cell: (holding) => <HoldingFollowing holding={holding} phone={phone} />,
  };
  if (phone) {
    return [
      title(open, false),
      {
        id: "line",
        header: "Artist, year, files and size",
        phone: "meta",
        cell: (holding) =>
          [holding.artist_credit.display, yearOf(holding.date), filesCount(holding), bytes(holding.size)]
            .filter(Boolean)
            .join(" · "),
      },
      state,
    ];
  }
  return [
    { ...title(open, true), header: "Title" },
    {
      id: "year",
      header: "Year",
      width: "fit",
      align: "end",
      cell: (holding) => <NumberCell value={yearOf(holding.date)} />,
    },
    {
      id: "file_count",
      header: "Files",
      width: "fit",
      cell: (holding) => <TextCell detail={bytes(holding.size)}>{filesCount(holding)}</TextCell>,
    },
    state,
  ];
}

/** `mirror`: the library is one, whose Holdings say how each stands. */
export function holdingColumns(
  phone: boolean,
  open: (holding: HoldingListItem) => void,
  mirror: boolean,
): ListColumn<HoldingListItem>[] {
  if (mirror) return mirrorColumns(phone, open);
  return phone ? phoneColumns(open) : desktopColumns(open);
}

/** About how much width each column the User can hide takes, for `holdingsMinWidth`. */
const columnWidths: Record<string, number> = {
  year: 70,
  folder: 260,
  formats: 100,
  size: 85,
  verdict: 115,
  files: 170,
  copy: 130,
};
const mirrorColumnWidths: Record<string, number> = { year: 70, file_count: 100, mirror: 110 };

/** The width below which the table scrolls sideways, for the columns it shows. */
export function holdingsMinWidth(hidden: string[], mirror: boolean): number {
  const widths = mirror ? mirrorColumnWidths : columnWidths;
  return Object.entries(widths).reduce((sum, [id, width]) => (hidden.includes(id) ? sum : sum + width), 300);
}
