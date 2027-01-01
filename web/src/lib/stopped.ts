// Who stopped something, in words (#1221). The API calls it cancelled; what
// Users read is "Stopped by User" when one stopped it, and "Stopped"
// when the server did, or when it was stopped before 1.9 kept who did.

import type { StoppedBy } from "@/client";

/** "Stopped by User", or "Stopped". */
export function stoppedWord(by: StoppedBy | null | undefined): string {
  return by === "user" ? "Stopped by User" : "Stopped";
}

/** The same inside a sentence: "stopped by User", or "stopped". */
export function stoppedInline(by: StoppedBy | null | undefined): string {
  return by === "user" ? "stopped by User" : "stopped";
}
