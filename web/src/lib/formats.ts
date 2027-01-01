// A Medium's Format (#497): what kind of medium it is, as published. A
// Disc's is its Medium's, and only CD Discs can be ripped.

import type { MediumFormat } from "@/client";

/** Every Format, in the order a form lists them. */
export const formats: readonly MediumFormat[] = ["cd", "vinyl", "cassette", "dvd", "blu_ray", "digital_media", "other"];

export const formatNames: Record<MediumFormat, string> = {
  cd: "CD",
  vinyl: "Vinyl",
  cassette: "Cassette",
  dvd: "DVD",
  blu_ray: "Blu-ray",
  digital_media: "Digital media",
  other: "Other",
};

/** Whether a Disc of this Format can be ripped. */
export const rippable = (format: MediumFormat) => format === "cd";

/**
 * A Release's Formats as one short line: "CD", "2 × CD", "CD + DVD".
 * Media of one Format in a row are counted together.
 */
export function formatsLine(media: readonly { format: MediumFormat }[]): string {
  const runs: { format: MediumFormat; count: number }[] = [];
  for (const { format } of media) {
    const last = runs[runs.length - 1];
    if (last && last.format === format) last.count++;
    else runs.push({ format, count: 1 });
  }
  return runs.map((r) => (r.count > 1 ? `${r.count} × ${formatNames[r.format]}` : formatNames[r.format])).join(" + ");
}
