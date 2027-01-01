// What a Release was published in and with, and its release status (#859,
// ADR 0020). Unknown is `null`.

import type { Packaging, ReleasePart, ReleaseStatus } from "@/client";

/** Packaging, as MusicBrainz names it. */
export const packagingNames: Record<Packaging, string> = {
  jewel_case: "Jewel case",
  slim_jewel_case: "Slim jewel case",
  super_jewel_box: "Super jewel box",
  digipak: "Digipak",
  digifile: "Digifile",
  digibook: "Digibook",
  book: "Book",
  box: "Box",
  cardboard_sleeve: "Cardboard sleeve",
  gatefold_cover: "Gatefold cover",
  plastic_sleeve: "Plastic sleeve",
  other: "Other",
  none: "None",
};

/** What a Release comes with, and a Copy may be missing. */
export const partNames: Record<ReleasePart, string> = {
  obi: "Obi",
  slipcase: "Slipcase",
};

export const statusNames: Record<ReleaseStatus, string> = {
  official: "Official",
  promotion: "Promotion",
  bootleg: "Bootleg",
  pseudo_release: "Pseudo-release",
  withdrawn: "Withdrawn",
  cancelled: "Cancelled",
};

/** "Obi, Slipcase", or nothing for none. */
export function partsLine(parts: readonly ReleasePart[]): string {
  return parts.map((part) => partNames[part]).join(", ");
}
