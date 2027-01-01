// How a Verdict looks, wherever it shows (docs/agents/web-design.md,
// "Verdicts"): the one list of its word, tone and icons, and the status and
// badge drawn from it.

import { Badge, StatusCell, type StatusTone } from "kumimono";
import { BadgeCheck, BadgeInfo, BadgeX, Check, createLucideIcon, type LucideIcon, X } from "lucide-react";

import { ripStateNames, type Verdict } from "@/components/browse/rips";

/**
 * A plain "i", which Lucide only has inside a circle or a badge. Upright, it
 * looks thinner than `Check` and `X`, so its strokes are wider than theirs.
 */
const Letter = createLucideIcon("letter-i", [
  ["path", { d: "M12 12v7", strokeWidth: 4, key: "stem" }],
  ["path", { d: "M12 4.5h.01", strokeWidth: 5, key: "dot" }],
]);

/**
 * `icon` is a Verdict beside its word, as in a table. `sign` is the same
 * without the badge's shape, for what has a shape of its own: a `Badge`, a
 * Track's square and the mark on a cover.
 *
 * Secure is neutral: nothing is wrong, and nobody else has confirmed it.
 */
export const verdicts: Record<Verdict, { label: string; tone: StatusTone; icon: LucideIcon; sign: LucideIcon }> = {
  accurate: { label: ripStateNames.accurate, tone: "success", icon: BadgeCheck, sign: Check },
  secure: { label: ripStateNames.secure, tone: "neutral", icon: BadgeInfo, sign: Letter },
  suspect: { label: ripStateNames.suspect, tone: "warning", icon: BadgeX, sign: X },
};

/** A Verdict's word, tone and plain sign, as the Kit's `Badge`, `StatusSquares` and covers take them. */
export function verdictSign(verdict: Verdict): { label: string; tone: StatusTone; icon: LucideIcon } {
  const { label, tone, sign } = verdicts[verdict];
  return { label, tone, icon: sign };
}

/** A Verdict in a list's row: its icon and word. */
export function VerdictStatus({ verdict }: { verdict: Verdict }) {
  const { label, tone, icon } = verdicts[verdict];
  return (
    <StatusCell tone={tone} icon={icon}>
      {label}
    </StatusCell>
  );
}

/** A Verdict on a Badge, beside a title. */
export function VerdictBadge({ verdict }: { verdict: Verdict }) {
  const { label, tone, icon } = verdictSign(verdict);
  return (
    <Badge tone={tone} icon={icon}>
      {label}
    </Badge>
  );
}
