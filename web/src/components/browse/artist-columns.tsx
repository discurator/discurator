// Browse › Artists (#263) as Kumimono `ListView` columns (#1067). Each
// Artist shows its Releases, Appears on, Copies and how many of those are
// ripped, in the sidebar's scope. A click anywhere on a row opens the Artist.
//
// Phone rows: the name, and under it the Original, the Releases and what
// else it appears on (or the Copies); and at the right the ripped share.

import { Link } from "@tanstack/react-router";
import {
  type ColumnChoice,
  EmptyValue,
  type ListColumn,
  NumberCell,
  ProgressCell,
  Text,
  TitleCell,
} from "kumimono";

import type { Artist, ArtistCounts, ArtistSort, MetadataSource } from "@/client";
import { TextName } from "@/components/catalogue/names";
import { formatNumber } from "@/lib/format";

import { SourcesCell } from "./source-tags";

/** A listed Artist, and its counts in the scope. */
export type ListedArtist = { artist: Artist; counts: ArtistCounts; suggested?: MetadataSource | null };

/** The columns the Columns menu offers, in order. */
export const artistColumnChoices: ColumnChoice[] = [
  { id: "name", label: "Name", alwaysShown: true },
  { id: "releases", label: "Releases" },
  { id: "appears_on", label: "Appears on" },
  { id: "copies", label: "Copies" },
  { id: "ripped", label: "Ripped" },
  { id: "sources", label: "Sources" },
];

/** The column whose header offers each of the Artists' sorts. */
export const artistSortColumns: Partial<Record<ArtistSort, string>> = {
  name: "name",
  sort_name: "name",
  releases: "releases",
  appears_on: "appears_on",
  copies: "copies",
  ripped: "ripped",
};

/** The share of its Copies with an Accurate or Secure Rip, or none without Copies. */
function rippedShare(counts: ArtistCounts): number | undefined {
  return counts.copies > 0 ? counts.ripped / counts.copies : undefined;
}

function percent(share: number): string {
  return `${Math.round(share * 100)}%`;
}

/** The Original, when another form is shown. */
function original(artist: Artist): string | undefined {
  return artist.name.display.value === artist.name.original ? undefined : artist.name.original;
}

/** The name, opening the Artist; on desktops over its Original. */
function name(withOriginal: boolean): ListColumn<ListedArtist> {
  return {
    id: "name",
    header: "Name",
    width: "wide",
    phone: "title",
    cell: ({ artist }) => (
      <TitleCell
        link={<Link to="/artists/$id" params={{ id: artist.id }} />}
        detail={withOriginal ? original(artist) : undefined}
      >
        <TextName text={artist.name} />
      </TitleCell>
    ),
  };
}

const desktopColumns: ListColumn<ListedArtist>[] = [
  name(true),
  {
    id: "releases",
    header: "Releases",
    width: "narrow",
    align: "end",
    cell: ({ counts }) => <NumberCell value={counts.releases} />,
  },
  {
    id: "appears_on",
    header: "Appears on",
    width: "narrow",
    align: "end",
    cell: ({ counts }) => <NumberCell value={counts.appears_on || undefined} />,
  },
  {
    id: "copies",
    header: "Copies",
    width: "narrow",
    align: "end",
    cell: ({ counts }) => <NumberCell value={counts.copies} />,
  },
  {
    id: "ripped",
    header: "Ripped",
    // As wide as its content: a share of the table cuts "100%" at 1280px.
    width: "fit",
    cell: ({ counts }) => {
      const share = rippedShare(counts);
      return share === undefined ? <EmptyValue /> : <ProgressCell value={share}>{percent(share)}</ProgressCell>;
    },
  },
  {
    id: "sources",
    header: "Sources",
    width: "fit",
    cell: ({ artist, suggested }) => <SourcesCell of={artist} suggested={suggested} kind="artist" />,
  },
];

const phoneColumns: ListColumn<ListedArtist>[] = [
  name(false),
  {
    id: "line",
    header: "Counts",
    phone: "meta",
    cell: ({ artist, counts }) =>
      [
        original(artist),
        count(counts.releases, "Release", "Releases"),
        counts.appears_on ? `appears on ${formatNumber(counts.appears_on)}` : count(counts.copies, "Copy", "Copies"),
      ]
        .filter(Boolean)
        .join(" · "),
  },
  {
    id: "ripped",
    header: "Ripped",
    phone: "status",
    cell: ({ counts }) => {
      const share = rippedShare(counts);
      return share === undefined ? null : (
        <Text size="small" muted numbers>
          {percent(share)}
        </Text>
      );
    },
  },
];

export function artistColumns(phone: boolean): ListColumn<ListedArtist>[] {
  return phone ? phoneColumns : desktopColumns;
}

function count(n: number, one: string, many: string): string {
  return `${formatNumber(n)} ${n === 1 ? one : many}`;
}
