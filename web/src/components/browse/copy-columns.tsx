// Browse's list of Copies as Kumimono `ListView` columns (#1057): a table
// on desktops and phone rows on phones. A row's title opens the Copy Sheet,
// and so does a click anywhere else on the row; "Open Release" is in the
// row's More menu.
//
// Phone rows: the cover at the left; the title, Artist credit and what a
// search matched; the Location on the line under them; and at the right the
// rip state over the photo count.

import { Link } from "@tanstack/react-router";
import {
  type ColumnChoice,
  CountCell,
  EmptyValue,
  ImageCell,
  type ListColumn,
  MenuItem,
  NumberCell,
  type RowActions,
  Tag,
  TextCell,
  TitleCell,
} from "kumimono";
import { Camera, Disc3, DiscAlbum, Search } from "lucide-react";

import type { Collection, Copy, CopySort, Location, SleeveCondition } from "@/client";
import { CreditName, matchedLine, TextName, yearOf } from "@/components/catalogue/names";
import { VerdictStatus } from "@/components/catalogue/verdicts";
import { copyMissingLine } from "@/components/copy/input";
import { copyLink } from "@/components/copy/open";
import { pathText } from "@/lib/catalogue";

import { coverImage } from "./list-parts";
import { copyHoldings, copyKindNames, type RipState, ripStateNames } from "./rips";

export type CopyLookups = {
  locations: Map<number, Location>;
  collections: Map<number, { name: string; access: Collection["access"] }>;
};

/**
 * The columns the Columns menu offers, in order. The cover isn't in it. The
 * photo count is since it is hidden until the User picks (#1140).
 */
export const browseColumnChoices: ColumnChoice[] = [
  { id: "title", label: "Title · Artist", alwaysShown: true },
  { id: "photos", label: "Photos" },
  { id: "year", label: "Year" },
  { id: "collection", label: "Collection" },
  { id: "location", label: "Location" },
  { id: "media", label: "Media" },
  { id: "sleeve", label: "Sleeve" },
  { id: "kind", label: "Kind" },
  { id: "rip", label: "Rip" },
  { id: "holdings", label: "Holdings" },
];

export function copyColumns({
  lookups,
  openCopy,
}: {
  lookups: CopyLookups;
  /** Opens the Copy Sheet over Browse. */
  openCopy: (id: number) => void;
}): ListColumn<Copy>[] {
  return [
    {
      id: "cover",
      header: "Cover",
      width: "image",
      phone: "media",
      cell: (copy) => <ImageCell image={coverImage(copy.release.front_image)} placeholder={Disc3} />,
    },
    {
      id: "title",
      header: "Title · Artist",
      width: "wide",
      phone: "title",
      cell: (copy) => (
        <TitleCell
          onOpen={() => openCopy(copy.id)}
          detail={<CreditName credit={copy.release.artist_credit} />}
          meta={matchedLine(copy.release.matched)}
          metaIcon={{ icon: Search, label: "Matched" }}
        >
          <TextName text={copy.release.title} />
        </TitleCell>
      ),
    },
    {
      id: "photos",
      header: "Photos",
      width: "fit",
      align: "end",
      phone: "status",
      cell: (copy) => (
        <CountCell
          value={copy.photo_count}
          icon={Camera}
          label={`${copy.photo_count} ${copy.photo_count === 1 ? "Photo" : "Photos"}`}
        />
      ),
    },
    {
      id: "year",
      header: "Year",
      width: "fit",
      align: "end",
      cell: (copy) => <NumberCell value={yearOf(copy.release.date)} />,
    },
    {
      id: "collection",
      header: "Collection",
      width: "narrow",
      cell: (copy) => <TextCell>{lookups.collections.get(copy.collection_id)?.name}</TextCell>,
    },
    {
      id: "location",
      header: "Location",
      width: "auto",
      phone: "meta",
      cell: (copy) => {
        const location = copy.location_id == null ? undefined : lookups.locations.get(copy.location_id);
        return location ? <TextCell>{pathText(location)}</TextCell> : <EmptyValue />;
      },
    },
    {
      id: "media",
      header: "Media",
      width: "fit",
      cell: (copy) => <MediaCondition copy={copy} />,
    },
    {
      id: "sleeve",
      header: "Sleeve",
      width: "fit",
      cell: (copy) => (copy.kind === "digital" ? <EmptyValue /> : <Grade condition={copy.sleeve_condition} />),
    },
    {
      id: "kind",
      header: "Kind",
      width: "fit",
      cell: (copy) => <TextCell>{copyKindNames[copy.kind]}</TextCell>,
    },
    {
      id: "rip",
      header: "Rip",
      width: "fit",
      phone: "status",
      cell: (copy) => <RipCell copy={copy} />,
    },
    {
      id: "holdings",
      header: "Holdings",
      // Media library names, cut short: since Kumimono 0.7 an auto column
      // keeps 160px, and Copies scrolled sideways at 1280px (#1140).
      width: "narrow",
      cell: (copy) => {
        const holdings = copyHoldings(copy);
        return holdings?.length ? <TextCell>{holdings.join(", ")}</TextCell> : <EmptyValue />;
      },
    },
  ];
}

/** A row's More menu: edit the Copy, or open its Release. */
export function copyRowActions(copy: Copy): RowActions {
  return {
    menu: (
      <>
        <MenuItem icon="edit" link={<Link {...copyLink(copy.id)} />}>Edit Copy</MenuItem>
        <MenuItem icon={DiscAlbum} link={<Link to="/releases/$id" params={{ id: copy.release.id }} />}>Open Release</MenuItem>
      </>
    ),
  };
}

/** A grade, in mono on a Tag; not graded is a muted "—". */
function Grade({ condition }: { condition: SleeveCondition | null | undefined }) {
  return condition ? <Tag mono>{condition}</Tag> : <EmptyValue />;
}

/** A Copy's media condition, its worst Disc's, and under it which Discs are missing (#506). */
function MediaCondition({ copy }: { copy: Copy }) {
  if (copy.kind === "digital") return <EmptyValue />;
  const missing = copyMissingLine(copy);
  const grade = <Grade condition={copy.media_condition} />;
  return missing ? <TextCell detail={missing}>{grade}</TextCell> : grade;
}

/** A Copy's rip state: its Verdict, "Not ripped", or "Digital" for a Digital Copy, which has none. */
function RipCell({ copy }: { copy: Copy }) {
  if (copy.kind === "digital") return <EmptyValue>{copyKindNames.digital}</EmptyValue>;
  const state: RipState | null | undefined = copy.rip_state;
  if (!state) return <EmptyValue />;
  if (state === "not_ripped") return <EmptyValue>{ripStateNames.not_ripped}</EmptyValue>;
  return <VerdictStatus verdict={state} />;
}

/** The column whose header offers each of the Copies' sorts. */
export const copySortColumns: Partial<Record<CopySort, string>> = {
  title: "title",
  artist: "title",
  date: "year",
  collection: "collection",
  location: "location",
  media_condition: "media",
  sleeve_condition: "sleeve",
  kind: "kind",
  rip_state: "rip",
};
