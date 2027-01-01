// A Condition Select (design: "Copy · Condition"): the grade in mono with its
// name beside it in the menu, best first, and "Not graded". Sleeves also get
// Generic and No Cover.

import { Select } from "kumimono";

import type { Condition, SleeveCondition } from "@/client";
import { conditions } from "@/components/browse/search";

import { type DiscGrade, MISSING, sleeveConditionNames, sleeveConditions } from "./input";

type Props<T> = {
  value: T | null;
  onChange: (value: T | null) => void;
  /** Names it where it isn't in a `Field`. */
  label?: string;
  readOnly?: boolean;
};

const option = (grade: SleeveCondition) => ({ value: grade, label: grade, detail: sleeveConditionNames[grade] });

export function ConditionSelect<T extends Condition | SleeveCondition>({
  value,
  onChange,
  sleeve = false,
  label,
  readOnly,
}: Props<T> & {
  /** Offer the sleeve-only Generic and No Cover. */
  sleeve?: boolean;
}) {
  return (
    <Select
      mono
      label={label}
      hideLabel
      placeholder="Not graded"
      value={value ?? undefined}
      onValueChange={(grade) => onChange((grade as T | undefined) ?? null)}
      readOnly={readOnly}
      options={(sleeve ? sleeveConditions : conditions).map(option)}
    />
  );
}

/**
 * A Disc's Select: its grade, "Not graded", or "Missing" for a Disc the
 * Copy hasn't got (#506), which then has no grade.
 */
export function DiscSelect({ value, onChange, label, readOnly }: Props<NonNullable<DiscGrade>>) {
  return (
    <Select
      mono
      label={label}
      hideLabel
      placeholder="Not graded"
      value={value ?? undefined}
      onValueChange={(grade) => onChange((grade as DiscGrade | undefined) ?? null)}
      readOnly={readOnly}
      options={[...conditions.map(option), { value: MISSING, label: "Missing" }]}
    />
  );
}
