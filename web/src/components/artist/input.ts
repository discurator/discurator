// An Artist as the body of `PUT /api/artists/{id}`, which replaces the
// whole Artist: each section changes its own part and keeps the rest as the
// server last sent it. Leaving the sort name out (`null`) makes it the
// name's Original; leaving an ID out clears it.

import type { Artist, ArtistInputWritable } from "@/client";
import { textInput } from "@/components/release/input";

export function artistInput(artist: Artist): ArtistInputWritable {
  return {
    name: textInput(artist.name),
    sort_name: artist.sort_name,
    musicbrainz_id: artist.musicbrainz_id ?? null,
    discogs_id: artist.discogs_id ?? null,
  };
}

const uuid = /[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/i;

/** A MusicBrainz artist ID from the ID or a link to it; `null` for blank. */
export function parseMusicBrainzArtist(value: string): string | null | undefined {
  const trimmed = value.trim();
  if (!trimmed) return null;
  if (/^https?:/i.test(trimmed) && !/musicbrainz\.org\/artist\//i.test(trimmed)) return undefined;
  return uuid.exec(trimmed)?.[0].toLowerCase() ?? undefined;
}

/** A Discogs artist number from the number or a link to it (`/artist/123-Name`). */
export function parseDiscogsArtist(value: string): number | null | undefined {
  const trimmed = value.trim();
  if (!trimmed) return null;
  const match = /^\d+$/.test(trimmed) ? [trimmed, trimmed] : /discogs\.com\/(?:[^/]+\/)?artist\/(\d+)/i.exec(trimmed);
  const n = match ? Number(match[1]) : NaN;
  return Number.isSafeInteger(n) && n > 0 ? n : undefined;
}

export const artistUrls = {
  musicbrainz: (id: string) => `https://musicbrainz.org/artist/${id}`,
  discogs: (id: number) => `https://www.discogs.com/artist/${id}`,
};
