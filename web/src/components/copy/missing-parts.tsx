// A Copy's Missing parts (#864): a checkbox for each part its Release comes
// with, ticked for what this Copy hasn't got. The Copy Sheet, Add's New
// Copy form and the Release's Add Copy all show it (#945).

import { CheckboxGroup } from "kumimono";

import type { ReleasePart } from "@/client";
import { partNames } from "@/lib/packaging";

export function MissingParts({
  comesWith,
  value,
  onChange,
  disabled,
}: {
  /** What the Release comes with: one checkbox each. */
  comesWith: ReleasePart[];
  value: ReleasePart[];
  onChange: (missing: ReleasePart[]) => void;
  disabled?: boolean;
}) {
  const parts = comesWith.map((part) => `${part === "obi" ? "an" : "a"} ${partNames[part].toLowerCase()}`);
  return (
    <CheckboxGroup
      label="Missing parts"
      hint={`The Release comes with ${parts.join(" and ")}. Tick what this Copy hasn't got.`}
      options={comesWith.map((part) => ({ value: part, label: `${partNames[part]} missing` }))}
      value={value}
      disabled={disabled}
      onValueChange={(missing) => onChange(comesWith.filter((part) => missing.includes(part)))}
    />
  );
}
