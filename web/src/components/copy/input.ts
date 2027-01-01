// A Copy's form: the draft the Sheet edits, and the `PUT /api/copies/{id}`
// body it saves. A `PUT` replaces everything, so the body always carries
// every field, the Discs included (one left out would become ungraded).

import type { Condition, Copy, CopyInput, Disc, ReleasePart, SleeveCondition } from "@/client";
import { conditionNames, conditions } from "@/components/browse/search";
import { formatNames } from "@/lib/formats";

/** A Disc the Copy hasn't got (#506), in a draft's place for a grade. */
export const MISSING = "missing";

/** What a draft says of a Disc: its grade, not graded, or missing. */
export type DiscGrade = Condition | null | typeof MISSING;

export type CopyDraft = {
  collection_id: number;
  location_id: number | null;
  sleeve_condition: SleeveCondition | null;
  sleeve_type: string;
  notes: string;
  discogs_folder_id: number | null;
  /** Each Disc's media condition, or that it's missing, by its Medium's id. */
  discs: Record<number, DiscGrade>;
  /** What its Release comes with that the Copy hasn't got (#864). */
  missing_parts: ReleasePart[];
  /** Each Disc's Pressing details as typed, by its Medium's id (#865): blank is none. */
  pressings: Record<number, Pressing>;
};

/** A Disc's Pressing details, as the form edits them. */
export type Pressing = { matrix: string; mastering_sid: string; mould_sid: string };

const blank = (value: string) => (value.trim() ? value.trim() : null);

export function draftOf(copy: Copy): CopyDraft {
  return {
    collection_id: copy.collection_id,
    location_id: copy.location_id ?? null,
    sleeve_condition: copy.sleeve_condition ?? null,
    sleeve_type: copy.sleeve_type ?? "",
    notes: copy.notes ?? "",
    discogs_folder_id: copy.discogs_folder_id ?? null,
    discs: Object.fromEntries(copy.discs.map((d) => [d.medium_id, d.missing ? MISSING : (d.media_condition ?? null)])),
    missing_parts: [...(copy.missing_parts ?? [])],
    pressings: Object.fromEntries(
      copy.discs.map((d) => [
        d.medium_id,
        { matrix: d.matrix ?? "", mastering_sid: d.mastering_sid ?? "", mould_sid: d.mould_sid ?? "" },
      ]),
    ),
  };
}

export function inputOf(copy: Copy, draft: CopyDraft): CopyInput {
  return {
    collection_id: draft.collection_id,
    location_id: draft.location_id,
    sleeve_condition: draft.sleeve_condition,
    sleeve_type: draft.sleeve_type.trim() || null,
    notes: draft.notes.trim() ? draft.notes : null,
    discogs_folder_id: draft.discogs_folder_id,
    missing_parts: draft.missing_parts,
    discs: copy.discs.map((d) => {
      const grade = draft.discs[d.medium_id] ?? null;
      const pressing = draft.pressings[d.medium_id];
      // A matrix keeps its lines, each trimmed; the codes are one line.
      const details = pressing
        ? {
            matrix: blank(
              pressing.matrix
                .split("\n")
                .map((line) => line.trim())
                .filter(Boolean)
                .join("\n"),
            ),
            mastering_sid: blank(pressing.mastering_sid),
            mould_sid: blank(pressing.mould_sid),
          }
        : {};
      return grade === MISSING
        ? { medium_id: d.medium_id, media_condition: null, missing: true, ...details }
        : { medium_id: d.medium_id, media_condition: grade, missing: false, ...details };
    }),
  };
}

/** The whole body for changing one thing about a Copy, keeping the rest. */
export function inputWith(copy: Copy, change: Partial<CopyDraft>): CopyInput {
  return inputOf(copy, { ...draftOf(copy), ...change });
}

export function sameInput(a: CopyInput, b: CopyInput): boolean {
  return JSON.stringify(a) === JSON.stringify(b);
}

/**
 * The Copy's media condition as the API derives it: its worst Disc's, or
 * none as soon as one Disc isn't graded (or it has no Discs). Missing Discs
 * are left out.
 */
export function worstOf(given: DiscGrade[]): Condition | null {
  const grades = given.filter((g) => g !== MISSING);
  if (grades.length === 0 || grades.some((g) => g == null)) return null;
  // `conditions` is best first.
  return grades.reduce((worst, g) => (conditions.indexOf(g!) > conditions.indexOf(worst!) ? g : worst));
}

/**
 * Which of a Copy's Discs are missing, as a line: "Disc 2 missing", or the
 * Format where it alone tells them apart ("DVD missing"); `null` for none.
 */
export function missingLine(discs: readonly Pick<Disc, "position" | "format">[], missing: (disc: number) => boolean): string | null {
  const gone = discs.filter((d) => missing(d.position));
  if (gone.length === 0) return null;
  const names = gone.map((d) =>
    d.format !== "cd" && discs.filter((other) => other.format === d.format).length === 1
      ? formatNames[d.format]
      : `Disc ${d.position}`,
  );
  return `${names.join(", ")} missing`;
}

/** {@link missingLine} for a Copy as the API has it. */
export function copyMissingLine(copy: Pick<Copy, "discs">): string | null {
  return missingLine(copy.discs, (position) => copy.discs.some((d) => d.position === position && d.missing));
}

/** The sleeve's choices: the grades, best first, then the two non-grades. */
export const sleeveConditions: readonly SleeveCondition[] = [...conditions, "Generic", "No Cover"];

export const sleeveConditionNames: Record<SleeveCondition, string> = {
  ...conditionNames,
  Generic: "Generic sleeve",
  "No Cover": "No cover",
};
