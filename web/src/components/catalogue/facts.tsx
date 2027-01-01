// Facts on a line, where some are machine values in the mono face (#1138):
// an Agent's host name, a path, a catalogue number.

import { Code } from "kumimono";
import { Fragment, type ReactNode } from "react";

/** The parts joined with " · ", as `parts.filter(Boolean).join(" · ")` does for strings, for a prop that takes a node. */
export function FactsLine({ parts }: { parts: ReactNode[] }) {
  return parts
    .filter((part) => part != null && part !== false && part !== "")
    .map((part, i) => (
      <Fragment key={i}>
        {i > 0 && " · "}
        {part}
      </Fragment>
    ));
}

/** A machine value in mono, or nothing, for a part of a `FactsLine`. */
export function code(value: string | null | undefined): ReactNode {
  return value ? <Code>{value}</Code> : undefined;
}

/** Labels, each with its catalogue number: "Harbour HRB-004, Tide 12". Nothing when there are none. */
export function labelsLine(labels: { label?: string | null; number?: string | null }[]): ReactNode {
  const named = labels.filter(({ label, number }) => label || number);
  if (named.length === 0) return undefined;
  return named.map(({ label, number }, i) => (
    <Fragment key={i}>
      {i > 0 && ", "}
      {label}
      {label && number && " "}
      {code(number)}
    </Fragment>
  ));
}
