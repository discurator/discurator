// The states of the work under Jobs (#1222): each one's word and Status tone,
// in one place, so that a Job, a Transfer, a Bulk job and its Holdings say the
// same thing the same way (web-design.md, "Consistency between pages"). The icon comes
// from the tone, and from `running`, which spins.

import { Badge, StatusCell, type StatusTone } from "kumimono";

import type { StoppedBy } from "@/client";
import { stoppedWord } from "@/lib/stopped";

export type State = { word: string; tone: StatusTone; /** Under way: a spinner. */ running?: boolean };

export const states = {
  planning: { word: "Planning", tone: "info", running: true },
  /** A Bulk job's, which waits for an Administrator to start it. */
  dryRun: { word: "Dry run ready", tone: "warning" },
  /** A Job made through the API to be looked at first: nothing starts it but whoever made it. */
  planned: { word: "Planned", tone: "neutral" },
  queued: { word: "Queued", tone: "neutral" },
  waitingForAgent: { word: "Waiting for Agent", tone: "warning" },
  waitingForSpace: { word: "Waiting for space", tone: "warning" },
  waitingForHours: { word: "Waiting for its hours", tone: "warning" },
  waitingForAdmin: { word: "Waiting for an Administrator", tone: "warning" },
  waitingToRetry: { word: "Waiting to try again", tone: "warning" },
  running: { word: "Running", tone: "info", running: true },
  copying: { word: "Copying", tone: "info", running: true },
  removing: { word: "Removing", tone: "info", running: true },
  stopping: { word: "Stopping", tone: "info", running: true },
  done: { word: "Done", tone: "success" },
  failed: { word: "Failed", tone: "danger" },
  refused: { word: "Refused", tone: "warning" },
  skipped: { word: "Skipped", tone: "neutral" },
} as const satisfies Record<string, State>;

/** "Stopped by User", or "Stopped" when the server did (#1221). */
export function stopped(by: StoppedBy | null | undefined): State {
  return { word: stoppedWord(by), tone: "neutral" };
}

/** A state in a list's row. */
export function StateCell({ state }: { state: State }) {
  return (
    <StatusCell tone={state.tone} running={state.running}>
      {state.word}
    </StatusCell>
  );
}

/** A state at the top of its page or Sheet. */
export function StateBadge({ state }: { state: State }) {
  return (
    <Badge tone={state.tone} toneIcon={!state.running} running={state.running}>
      {state.word}
    </Badge>
  );
}
