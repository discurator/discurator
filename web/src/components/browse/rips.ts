// Rip state and Holdings on Browse: the Rip column and the Verdict dots, the
// Holdings column, the "ripped" and "Suspect" counts in the summary line,
// and the rip-state and Holdings filters. Both come from the API: rip state
// from `Copy.rip_state`, `CopySummary.rip_states` and `?rip_state=`, and
// Holdings from `Copy.media_libraries` (the libraries holding its Release)
// and `?has_holdings=`. Everything Browse shows of them goes through the
// functions here, which may answer `undefined` ("the API doesn't say"), and
// Browse hides what they don't answer. Nothing here makes data up.

import type { Copy, CopyKind, CopySummary } from "@/client";

/** A Rip's Verdict. */
export type Verdict = "accurate" | "secure" | "suspect";

/** What the rip-state filter picks: a Verdict, or not ripped. */
export type RipState = Verdict | "not_ripped";

export const ripStates: readonly RipState[] = ["accurate", "secure", "suspect", "not_ripped"];

export const ripStateNames: Record<RipState, string> = {
  accurate: "Accurate",
  secure: "Secure",
  suspect: "Suspect",
  not_ripped: "Not ripped",
};

/** The Copy's rip state: its worst CD Disc's best Rip. A Digital Copy has none. */
export function copyRipState(copy: Copy): RipState | undefined {
  return copy.rip_state ?? undefined;
}

/** The Media libraries holding the Copy's Release, by name. */
export function copyHoldings(copy: Copy): string[] | undefined {
  return copy.media_libraries.map((library) => library.name);
}

/**
 * How many Copies are ripped (every CD Disc has a Rip, whatever its
 * Verdict) and how many of those are Suspect, for the summary line. Digital
 * Copies are neither.
 */
export function summaryRips(summary: CopySummary): { ripped: number; suspect: number } | undefined {
  return {
    ripped: summary.total - summary.digital - summary.rip_states.not_ripped,
    suspect: summary.rip_states.suspect,
  };
}

/** The list's parameter for the rip-state filter. */
export const ripStateParam: string | undefined = "rip_state";

/** The list's parameter for the Holdings filter. */
export const holdingsParam: string | undefined = "has_holdings";

/** Whether to offer the rip-state filter (#52). */
export function hasRipFilter(summary: CopySummary | undefined): boolean {
  return ripStateParam !== undefined && !!summary && summaryRips(summary) !== undefined;
}

/** Whether to offer the Holdings filter (#56). */
export function hasHoldingsFilter(summary: CopySummary | undefined): boolean {
  return holdingsParam !== undefined && !!summary;
}

/** Whether any Copy of `copies` says how it is ripped, or that it is Digital. */
export function showsRips(copies: readonly Copy[]): boolean {
  return copies.some((copy) => copyRipState(copy) !== undefined || copy.kind === "digital");
}

/** Whether any Copy of `copies` says what holds it. */
export function showsHoldings(copies: readonly Copy[]): boolean {
  return copies.some((copy) => copyHoldings(copy) !== undefined);
}

/** A Copy's kind, for people (#498). */
export const copyKindNames: Record<CopyKind, string> = { physical: "Physical", digital: "Digital" };

export const copyKinds: readonly CopyKind[] = ["physical", "digital"];
