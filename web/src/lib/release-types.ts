// A Release's type (#499): what kind of Release it is, from MusicBrainz's
// release group or Discogs' format descriptions. Unknown is `null`.

import type { ReleaseType } from "@/client";

/** Every type, in the order a form lists them. */
export const releaseTypes: readonly ReleaseType[] = ["album", "single", "ep", "compilation", "live", "soundtrack", "other"];

export const releaseTypeNames: Record<ReleaseType, string> = {
  album: "Album",
  single: "Single",
  ep: "EP",
  compilation: "Compilation",
  live: "Live",
  soundtrack: "Soundtrack",
  other: "Other",
};
