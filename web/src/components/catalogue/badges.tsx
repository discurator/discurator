// The Condition badge (design system: ConditionBadge). A Verdict's are in
// `verdicts.tsx`.

import { Tag } from "kumimono";

import type { SleeveCondition } from "@/client";

/** A grade, in mono on a Tag: grades share one neutral colour, since the grade is the information. */
export function ConditionBadge({ condition }: { condition: SleeveCondition }) {
  return <Tag mono>{condition}</Tag>;
}
