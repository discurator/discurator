// Browse › Releases (#263) as Kumimono `ListView` columns (#1067): a table
// on desktops and phone rows on phones. Each Release shows its Copies in the
// sidebar's scope, and the best Verdict among them. A click anywhere on a
// row opens the Release.
//
// Phone rows: the cover at the left; the title, and under it the Artist
// credit, the year and how many Copies, then what a search matched; and at
// the right the rip state.

import { Link } from "@tanstack/react-router";
import {
  type ColumnChoice,
  EmptyValue,
  ImageCell,
  type ListColumn,
  NumberCell,
  TagsCell,
  TextCell,
  TitleCell,
} from "kumimono";
import { Disc3, Search } from "lucide-react";
import type { ReactNode } from "react";

import type { MetadataSource, ReleaseCopies, ReleaseSort, ReleaseSummary } from "@/client";
import { labelsLine } from "@/components/catalogue/facts";
import { CreditName, matchedLine, TextName, yearOf } from "@/components/catalogue/names";
import { VerdictStatus } from "@/components/catalogue/verdicts";
import { formatNumber } from "@/lib/format";
import { packagingNames, partNames, statusNames } from "@/lib/packaging";

import { coverImage } from "./list-parts";
import { ripStateNames } from "./rips";
import { SourcesCell } from "./source-tags";

/** A listed Release, its Copies in the scope, and the source a Suggested link waits for (#700). */
export type ListedRelease = { release: ReleaseSummary; copies: ReleaseCopies; suggested?: MetadataSource | null };

/** The columns the Columns menu offers, in order. The cover isn't in it. */
export const releaseColumnChoices: ColumnChoice[] = [
  { id: "title", label: "Title · Artist", alwaysShown: true },
  { id: "year", label: "Year" },
  { id: "country", label: "Country" },
  { id: "labels", label: "Labels" },
  { id: "genres", label: "Genres" },
  { id: "packaging", label: "Packaging" },
  { id: "status", label: "Release status" },
  { id: "original_date", label: "Original date" },
  { id: "media", label: "Media" },
  { id: "copies", label: "Copies" },
  { id: "rip", label: "Rip" },
  { id: "sources", label: "Sources" },
];

/** The column whose header offers each of the Releases' sorts. */
export const releaseSortColumns: Partial<Record<ReleaseSort, string>> = {
  title: "title",
  artist: "title",
  date: "year",
  country: "country",
  packaging: "packaging",
  status: "status",
  original_date: "original_date",
  copies: "copies",
  rip_state: "rip",
};

const cover: ListColumn<ListedRelease> = {
  id: "cover",
  header: "Cover",
  width: "image",
  phone: "media",
  cell: ({ release }) => <ImageCell image={coverImage(release.front_image)} placeholder={Disc3} />,
};

/**
 * The title, opening the Release, over a line under it (on desktops its
 * Artist credit) and, while searching, what the search matched when it was
 * a Medium or a Track (#1053), as Copies show it.
 */
function title(detail: (row: ListedRelease) => ReactNode): ListColumn<ListedRelease> {
  return {
    id: "title",
    header: "Title · Artist",
    // Shares with Labels what the others leave: a wide one would take it all.
    width: "auto",
    phone: "title",
    cell: (row) => (
      <TitleCell
        link={<Link to="/releases/$id" params={{ id: row.release.id }} />}
        detail={detail(row)}
        meta={matchedLine(row.release.matched)}
        metaIcon={{ icon: Search, label: "Matched" }}
      >
        <TextName text={row.release.title} />
      </TitleCell>
    ),
  };
}

const rip: ListColumn<ListedRelease> = {
  id: "rip",
  header: "Rip",
  width: "fit",
  cell: ({ copies: { rip_state: state } }) => {
    if (!state) return <EmptyValue />;
    if (state === "not_ripped") return <EmptyValue>{ripStateNames.not_ripped}</EmptyValue>;
    return <VerdictStatus verdict={state} />;
  },
};

const desktopColumns: ListColumn<ListedRelease>[] = [
  cover,
  title(({ release }) => <CreditName credit={release.artist_credit} />),
  {
    id: "year",
    header: "Year",
    width: "fit",
    align: "end",
    cell: ({ release }) => <NumberCell value={yearOf(release.date)} />,
  },
  {
    id: "country",
    header: "Country",
    width: "fit",
    cell: ({ release }) => (release.country ? <TextCell>{release.country}</TextCell> : <EmptyValue />),
  },
  {
    id: "labels",
    header: "Labels",
    width: "auto",
    cell: ({ release }) => <LabelsCell release={release} />,
  },
  {
    id: "genres",
    header: "Genres",
    width: "fit",
    cell: ({ release }) => <TagsCell tags={release.genres.map((genre) => ({ label: genre }))} max={1} />,
  },
  {
    id: "packaging",
    header: "Packaging",
    width: "fit",
    cell: ({ release }) => <PackagingCell release={release} />,
  },
  {
    id: "status",
    header: "Release status",
    width: "fit",
    cell: ({ release }) => (release.status ? <TextCell>{statusNames[release.status]}</TextCell> : <EmptyValue />),
  },
  {
    id: "original_date",
    header: "Original date",
    width: "fit",
    cell: ({ release }) =>
      release.original_date ? <TextCell mono>{release.original_date}</TextCell> : <EmptyValue />,
  },
  {
    id: "media",
    header: "Media",
    width: "fit",
    cell: ({ release }) => <TextCell>{count(release.medium_count, "Medium", "Media")}</TextCell>,
  },
  {
    id: "copies",
    header: "Copies",
    width: "fit",
    align: "end",
    cell: ({ copies }) => <NumberCell value={copies.count} />,
  },
  rip,
  {
    id: "sources",
    header: "Sources",
    width: "fit",
    cell: ({ release, suggested }) => <SourcesCell of={release} suggested={suggested} kind="release" />,
  },
];

const phoneColumns: ListColumn<ListedRelease>[] = [
  cover,
  // The line under the title is the credit, the year and the Copies, so
  // what a search matched comes after it.
  title(({ release, copies }) => (
    <>
      <CreditName credit={release.artist_credit} />
      {[yearOf(release.date), count(copies.count, "Copy", "Copies")].map((part) => part && ` · ${part}`)}
    </>
  )),
  {
    id: "rip",
    header: "Rip",
    phone: "status",
    // A Verdict only: a phone's line is too short to say what isn't ripped.
    cell: ({ copies: { rip_state: state } }) =>
      state && state !== "not_ripped" ? <VerdictStatus verdict={state} /> : null,
  },
];

export function releaseColumns(phone: boolean): ListColumn<ListedRelease>[] {
  return phone ? phoneColumns : desktopColumns;
}

/** The main label and its catalogue number, over how many more there are (#878). */
function LabelsCell({ release }: { release: ReleaseSummary }) {
  const [main, ...more] = release.labels;
  if (!main) return <EmptyValue />;
  return (
    <TextCell detail={more.length > 0 ? `+${more.length} more` : undefined}>
      {labelsLine([{ label: main.label, number: main.catalogue_number }])}
    </TextCell>
  );
}

/** The Packaging, over what it comes with. */
function PackagingCell({ release }: { release: ReleaseSummary }) {
  const parts = release.comes_with.map((part) => partNames[part].toLowerCase()).join(", ");
  const packaging = release.packaging ? packagingNames[release.packaging] : undefined;
  if (!parts) return packaging ? <TextCell>{packaging}</TextCell> : <EmptyValue />;
  return <TextCell detail={parts}>{packaging ?? <EmptyValue />}</TextCell>;
}

function count(n: number, one: string, many: string): string {
  return `${formatNumber(n)} ${n === 1 ? one : many}`;
}
