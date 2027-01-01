// An Artist's type (#867, ADR 0020), as MusicBrainz has them, and what its
// dates are called by it: a person is born and dies, a group forms and
// breaks up (#876).

import type { ArtistType } from "@/client";

export const artistTypeNames: Record<ArtistType, string> = {
  person: "Person",
  group: "Group",
  orchestra: "Orchestra",
  choir: "Choir",
  character: "Character",
  other: "Other",
};

export const artistTypes = Object.keys(artistTypeNames) as ArtistType[];

/** The begin and end dates' names for an Artist of `type`. */
export function dateNames(type: ArtistType | null | undefined): { begin: string; end: string } {
  if (type === "person" || type === "character") return { begin: "Born", end: "Died" };
  if (type === "group" || type === "orchestra" || type === "choir") return { begin: "Formed", end: "Broke up" };
  return { begin: "Began", end: "Ended" };
}
