// Names as the User sees them. The API resolves every Text to the User's
// preferred Variant (`display`); the Original shows in a Tooltip when it is
// a Variant that is shown, since these lines are short of space. Never pick
// Variants here.

import { Link } from "@tanstack/react-router";
import { TextLink, TextTooltip } from "kumimono";
import { Fragment, type ReactNode } from "react";

import type { ArtistCredit, SearchMatch, Text } from "@/client";

/** A Text's displayed form; its Original in a Tooltip when they differ. */
export function TextName({ text }: { text: Text }) {
  return (
    <WithOriginal original={text.display.tag ? text.original : undefined}>
      {text.display.value}
    </WithOriginal>
  );
}

/** An Artist credit as the User sees it; the Original in a Tooltip. */
export function CreditName({ credit }: { credit: ArtistCredit }) {
  return (
    <WithOriginal original={credit.display !== credit.original ? credit.original : undefined}>
      {credit.display}
    </WithOriginal>
  );
}

/**
 * An Artist credit as the User sees it, each credited Artist a link to its
 * page. It reads as `credit.display`: each entry's name (the name it is
 * credited as, else the Artist's own) in its displayed form, then its
 * joining phrase.
 */
export function CreditLinks({ credit }: { credit: ArtistCredit }) {
  return credit.entries.map((entry, i) => (
    <Fragment key={i}>
      <TextLink plain link={<Link to="/artists/$id" params={{ id: entry.artist.id }} />}>
        {(entry.credited_name ?? entry.artist.name).display.value}
      </TextLink>
      {entry.join_phrase}
    </Fragment>
  ));
}

function WithOriginal({ original, children }: { original?: string; children: ReactNode }) {
  if (!original) return children;
  return <TextTooltip content={original}>{children}</TextTooltip>;
}

/**
 * Why a search found this Release, when its own title, credit and codes
 * don't show it: the best Medium or Track that matched (`release.matched`).
 */
export function matchedLine(matched: SearchMatch[] | null | undefined): string | undefined {
  const first = matched?.[0];
  if (!first) return undefined;
  if (first.field === "medium_title") {
    return first.medium_title?.display.value ?? `Disc ${first.medium_position}`;
  }
  const track = first.track;
  if (!track) return undefined;
  const line = `Disc ${first.medium_position} · ${track.number}. ${track.title.display.value}`;
  return first.field === "track_artist_credit" && track.artist_credit
    ? `${line} · ${track.artist_credit.display}`
    : line;
}

/** The year of a partial date (`1998`, `1998-04`, `1998-04-01`). */
export function yearOf(date: string | null | undefined): string | undefined {
  return date ? date.slice(0, 4) : undefined;
}
