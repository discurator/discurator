// The small marks of Suggested links: a candidate's strength, and the source
// something is linked to beside the one it lacks.

import { Badge, type StatusTone, TagsCell } from "kumimono";

import type { MetadataSource, Strength } from "@/client";

import { otherSource, sourceNames, sourceShort, strengthNames } from "./text";

export const strengthTones: Record<Strength, StatusTone> = { strong: "success", good: "neutral", weak: "neutral" };

export function StrengthMark({ strength }: { strength: Strength }) {
  return <Badge tone={strengthTones[strength]}>{strengthNames[strength]}</Badge>;
}

/** The source it is linked to, then the source it lacks (dashed). */
export function SourcePair({ source }: { source: MetadataSource }) {
  return (
    <TagsCell
      tags={[
        { label: sourceShort[otherSource(source)], mono: true },
        { label: sourceShort[source], mono: true, missing: `Missing ${sourceNames[source]}` },
      ]}
    />
  );
}
