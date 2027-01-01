// A Release as the body of `PUT /api/releases/{id}`, which replaces the
// whole Release. Each section edits its own part of this and leaves the rest
// as the server last sent it, ids included, so Media and Tracks (and the
// Discs and images that refer to them) are kept.

import type {
  ArtistCredit,
  ArtistCreditInputWritable,
  Medium,
  MediumInputWritable,
  Release,
  ReleaseInputWritable,
  Text,
  TextWritable,
  Track,
  TrackInputWritable,
} from "@/client";

export function textInput(text: Text): TextWritable {
  return { original: text.original, variants: text.variants.map((v) => ({ ...v })) };
}

export function creditInput(credit: ArtistCredit): ArtistCreditInputWritable {
  return {
    entries: credit.entries.map((e) => ({
      artist_id: e.artist.id,
      credited_name: e.credited_name ? textInput(e.credited_name) : null,
      join_phrase: e.join_phrase,
    })),
  };
}

export function trackInput(track: Track): TrackInputWritable {
  return {
    id: track.id,
    position: track.position,
    number: track.number,
    title: textInput(track.title),
    length_ms: track.length_ms ?? null,
    artist_credit: track.artist_credit ? creditInput(track.artist_credit) : null,
  };
}

export function mediumInput(medium: Medium): MediumInputWritable {
  return {
    id: medium.id,
    position: medium.position,
    title: medium.title ? textInput(medium.title) : null,
    format: medium.format,
    disc_ids: [...medium.disc_ids],
    tracks: medium.tracks.map(trackInput),
  };
}

/** The Release as it is: `PUT` it back and nothing changes. */
export function releaseInput(release: Release): ReleaseInputWritable {
  return {
    title: textInput(release.title),
    artist_credit: creditInput(release.artist_credit),
    date: release.date ?? null,
    label: release.label ?? null,
    catalogue_number: release.catalogue_number ?? null,
    barcode: release.barcode ?? null,
    country: release.country ?? null,
    genre: release.genre ?? null,
    release_type: release.release_type ?? null,
    notes: release.notes ?? null,
    musicbrainz_id: release.musicbrainz_id ?? null,
    discogs_id: release.discogs_id ?? null,
    media: release.media.map(mediumInput),
  };
}

/** A form's string as the API takes it: blank is none. */
export function blankToNull(value: string): string | null {
  const trimmed = value.trim();
  return trimmed === "" ? null : trimmed;
}

/** `4:12`, or `1:02:03` past an hour. */
export function formatLength(ms: number | null | undefined): string {
  if (ms == null) return "";
  const total = Math.round(ms / 1000);
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = String(total % 60).padStart(2, "0");
  return h ? `${h}:${String(m).padStart(2, "0")}:${s}` : `${m}:${s}`;
}

/**
 * A typed length back in milliseconds: `4:12`, `1:02:03`, or seconds alone.
 * Blank is unknown (`null`); anything else unreadable is `undefined`.
 */
export function parseLength(value: string): number | null | undefined {
  const trimmed = value.trim();
  if (trimmed === "") return null;
  if (!/^\d+(:\d{1,2}){0,2}$/.test(trimmed)) return undefined;
  const parts = trimmed.split(":").map(Number);
  if (parts.slice(1).some((p) => p >= 60)) return undefined;
  const seconds = parts.reduce((total, part) => total * 60 + part, 0);
  return seconds * 1000;
}

/** The Tracks' lengths added up, when every one is known. */
export function mediumLength(medium: { tracks: { length_ms?: number | null }[] }): number | undefined {
  let total = 0;
  for (const track of medium.tracks) {
    if (track.length_ms == null) return undefined;
    total += track.length_ms;
  }
  return medium.tracks.length ? total : undefined;
}

/** Whether a typed date is a partial date the API takes: YYYY[-MM[-DD]]. */
export function isPartialDate(value: string): boolean {
  const match = /^(\d{4})(?:-(\d{2})(?:-(\d{2}))?)?$/.exec(value);
  if (!match) return false;
  const [, , month, day] = match;
  if (month && (Number(month) < 1 || Number(month) > 12)) return false;
  if (day && (Number(day) < 1 || Number(day) > 31)) return false;
  return true;
}

/** The two Texts say the same, Variants included. */
export function sameText(a: TextWritable | null | undefined, b: TextWritable | null | undefined): boolean {
  if (!a || !b) return !a && !b;
  return (
    a.original === b.original &&
    a.variants.length === b.variants.length &&
    a.variants.every((v, i) => v.tag === b.variants[i].tag && v.value === b.variants[i].value)
  );
}
