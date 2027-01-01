// Words for Suggested links (#700; design: "Discurator 1.5 Suggested
// links"): sources, strengths and counts, as the page, the Sheet and the
// dialog say them.

import type { MetadataSource, Strength, SuggestedLink, SuggestedLinkCandidate } from "@/client";
import { clock, daysSince, formatNumber, shortDay } from "@/lib/format";

export const sourceNames: Record<MetadataSource, string> = { musicbrainz: "MusicBrainz", discogs: "Discogs" };
export const sourceShort: Record<MetadataSource, string> = { musicbrainz: "MB", discogs: "DG" };

/** The other source: the one a Suggested link's object is linked to. */
export function otherSource(source: MetadataSource): MetadataSource {
  return source === "musicbrainz" ? "discogs" : "musicbrainz";
}

export const strengthNames: Record<Strength, string> = { strong: "Strong", good: "Good", weak: "Weak" };

export function n(value: number): string {
  return formatNumber(value);
}

/** "1 Release", "3 Artists". */
export function count(value: number, one: string, many: string): string {
  return `${n(value)} ${value === 1 ? one : many}`;
}

/** The object's name: the Release's title, or the Artist's name. */
export function objectName(link: SuggestedLink): string {
  return link.release?.title.display.value ?? link.artist?.name.display.value ?? "…";
}

/** A candidate's facts in one line: "2014 · Sweden · NRS-220 · 2×CD". */
export function candidateFacts(candidate: SuggestedLinkCandidate): string {
  if (candidate.artist) {
    const a = candidate.artist;
    const span = [a.begin, a.end].filter(Boolean).join("–");
    return [a.disambiguation, a.area, span].filter(Boolean).join(" · ");
  }
  const media =
    candidate.medium_count != null && candidate.formats.length > 0
      ? `${candidate.medium_count > 1 ? `${candidate.medium_count}×` : ""}${candidate.formats.join(" + ")}`
      : candidate.formats.join(", ");
  return [candidate.date?.slice(0, 4), candidate.country, candidate.catalogue_number, media].filter(Boolean).join(" · ");
}

export { sentence } from "@/lib/format";

/** "about 15 minutes", "about 1 h 40 min". */
export function duration(seconds: number): string {
  if (seconds < 90) return "about a minute";
  const minutes = Math.round(seconds / 60);
  if (minutes < 60) return `about ${minutes} minutes`;
  const hours = Math.floor(minutes / 60);
  const rest = minutes % 60;
  return rest ? `about ${hours} h ${rest} min` : `about ${hours} h`;
}

/** "today at 16:40", "yesterday at 09:12", "on 3 Nov at 18:00". */
export function at(iso: string, now = new Date()): string {
  const days = daysSince(iso, now);
  if (days === 0) return `today at ${clock(iso)}`;
  if (days === 1) return `yesterday at ${clock(iso)}`;
  return `on ${shortDay(iso, { now })} at ${clock(iso)}`;
}
