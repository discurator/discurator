// What a Pull shows of each field, for the Pull page (`pull-page.tsx`, #874):
// the sources' names and pages, each field's name and value as a line, and
// a tracklist's differences. The page itself is Pull from both sources.

import type { MetadataSource, PullCredit, PullTrack, PullValues, ReleaseField, Variant } from "@/client";
import { countryName } from "@/components/release/countries";
import { formatLength } from "@/components/release/input";
import { formatsLine } from "@/lib/formats";
import { releaseTypeNames } from "@/lib/release-types";
import { packagingNames, partsLine, statusNames } from "@/lib/packaging";

export const sourceNames: Record<MetadataSource, string> = {
  musicbrainz: "MusicBrainz",
  discogs: "Discogs",
};

/** The source's own page for a release. */
export function sourceUrl(source: MetadataSource, externalId: string): string {
  if (source === "musicbrainz") return `https://musicbrainz.org/release/${externalId}`;
  // A Discogs release's master is kept as `master/<id>` (#860).
  return externalId.startsWith("master/")
    ? `https://www.discogs.com/${externalId}`
    : `https://www.discogs.com/release/${externalId}`;
}

export const fieldNames: Record<ReleaseField, string> = {
  title: "Title",
  title_variants: "Title Variants",
  artist_credit: "Artist credit",
  date: "Date",
  label: "Label",
  catalogue_number: "Catalogue number",
  labels: "Labels",
  barcode: "Barcode",
  country: "Country",
  genre: "Genre",
  genres: "Genres",
  release_type: "Type",
  packaging: "Packaging",
  comes_with: "Comes with",
  status: "Release status",
  original_date: "Original date",
  tracklist: "Tracklist",
  formats: "Formats",
  tracklist_variants: "Tracklist Variants",
  isrcs: "ISRCs",
};

export const monoFields = new Set<ReleaseField>(["date", "catalogue_number", "barcode", "original_date"]);

function trackCount(values: PullValues): number {
  return values.tracklist.reduce((n, m) => n + m.tracks.length, 0);
}

/** A field's value as a line, or `undefined` when it has none. */
export function valueOf(
  field: ReleaseField,
  values: PullValues,
  upstream: boolean,
  current?: PullValues,
): string | undefined {
  switch (field) {
    case "title":
      return values.title.original;
    case "title_variants": {
      // The title's, then the credited names' (#177).
      const parts = values.title.variants.map((v) => `${v.tag} ${v.value}`);
      for (const v of creditedVariants(values.artist_credit)) parts.push(`${v.tag} ${v.value} (credit)`);
      return parts.length ? parts.join(" · ") : undefined;
    }
    case "artist_credit": {
      const added = upstream ? values.artist_credit.entries.filter((e) => e.artist_id == null).length : 0;
      return `${values.artist_credit.original}${added > 0 ? ` · ${added === 1 ? "a new Artist" : `${added} new Artists`}` : ""}`;
    }
    case "country":
      return countryName(values.country);
    case "tracklist": {
      const n = trackCount(values);
      const media = values.tracklist.length > 1 ? ` on ${values.tracklist.length} Media` : "";
      const differ = upstream && current ? trackDifferences(current, values).length : 0;
      return `${n} ${n === 1 ? "Track" : "Tracks"}${media}${differ ? `, ${differ} differ` : ""}`;
    }
    case "packaging":
      return values.packaging ? packagingNames[values.packaging] : undefined;
    case "comes_with":
      return values.comes_with.length ? partsLine(values.comes_with) : undefined;
    case "status":
      return values.status ? statusNames[values.status] : undefined;
    case "original_date":
      return values.original_date ?? undefined;
    case "release_type":
      return values.release_type ? releaseTypeNames[values.release_type] : undefined;
    case "formats":
      return values.tracklist.length ? formatsLine(values.tracklist) : undefined;
    case "tracklist_variants": {
      const tags = new Set<string>();
      let tracks = 0;
      for (const m of values.tracklist)
        for (const t of m.tracks) {
          const credited = t.artist_credit ? creditedVariants(t.artist_credit) : [];
          if (t.title.variants.length || credited.length) tracks++;
          for (const v of [...t.title.variants, ...credited]) tags.add(v.tag);
        }
      return tracks ? `${tracks} ${tracks === 1 ? "Track" : "Tracks"} with ${[...tags].sort().join(", ")}` : undefined;
    }
    case "genres":
      return values.genres.length ? values.genres.join(", ") : undefined;
    case "isrcs": {
      const tracks = values.tracklist.flatMap((m) => m.tracks).filter((t) => t.isrcs.length).length;
      return tracks ? `${tracks} ${tracks === 1 ? "Track" : "Tracks"} with ISRCs` : undefined;
    }
    case "labels":
      return values.labels.length
        ? values.labels.map((e) => [e.label, e.catalogue_number].filter((side) => side).join(" ")).join("; ")
        : undefined;
    default: {
      return values[field] || undefined;
    }
  }
}

/** The Variants of the names a credit credits, in entry order. */
function creditedVariants(credit: PullCredit): Variant[] {
  return credit.entries.flatMap((entry) => entry.credited_name?.variants ?? []);
}

export type Difference = { where: string; current?: PullTrack; upstream?: PullTrack };

export function trackLine(track: PullTrack | undefined): string {
  if (!track) return "—";
  const length = formatLength(track.length_ms);
  return [track.title.original, length].filter(Boolean).join(" · ");
}

/** Tracks that differ in place: number, title, length or credit. */
export function trackDifferences(current: PullValues, upstream: PullValues): Difference[] {
  const differences: Difference[] = [];
  const media = Math.max(current.tracklist.length, upstream.tracklist.length);
  for (let m = 0; m < media; m++) {
    const a = current.tracklist[m]?.tracks ?? [];
    const b = upstream.tracklist[m]?.tracks ?? [];
    for (let t = 0; t < Math.max(a.length, b.length); t++) {
      const x = a[t];
      const y = b[t];
      const same =
        x &&
        y &&
        x.number === y.number &&
        x.title.original === y.title.original &&
        formatLength(x.length_ms) === formatLength(y.length_ms) &&
        (x.artist_credit?.original ?? null) === (y.artist_credit?.original ?? null);
      if (!same) {
        differences.push({
          where: media > 1 ? `${m + 1}.${t + 1}` : String(t + 1),
          current: x,
          upstream: y,
        });
      }
    }
  }
  return differences;
}
