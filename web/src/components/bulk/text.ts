// What a bulk job (#524, #520) is called, in the page's words: "Rename 2,994
// Holdings", "Renaming 2,994 Holdings", "Rename 2,980 Holdings" (its button),
// "renamed" (what succeeded).

import type { BulkAction, BulkJob, MediaLibrary } from "@/client";
import { formatNumber } from "@/lib/format";

export function n(value: number): string {
  return formatNumber(value);
}

export function holdings(count: number): string {
  return `${n(count)} ${count === 1 ? "Holding" : "Holdings"}`;
}

type Words = {
  /** "Rename", "Fix tags on": before the Holdings. */
  verb: string;
  /** "Renaming", "Fixing tags on". */
  ing: string;
  /** "renamed": what its succeeded items are. */
  done: string;
  /** "to rename": what its planned items are. */
  to: string;
};

const words: Record<BulkAction, Words> = {
  rename: { verb: "Rename", ing: "Renaming", done: "renamed", to: "to rename" },
  fix_tags: { verb: "Fix tags on", ing: "Fixing tags on", done: "fixed", to: "to fix" },
  replay_gain: { verb: "Write ReplayGain on", ing: "Writing ReplayGain on", done: "written", to: "to measure" },
  verify: { verb: "Verify", ing: "Verifying", done: "verified", to: "to verify" },
  copy: { verb: "Copy", ing: "Copying", done: "copied", to: "to copy" },
  move: { verb: "Move", ing: "Moving", done: "moved", to: "to move" },
  restore: { verb: "Restore", ing: "Restoring", done: "restored", to: "to restore" },
};

export function actionWords(action: BulkAction): Words {
  return words[action];
}

/** Whether it moves folders, and so has files left behind (a copy or restore leaves its source as it is). */
export function movesFolders(action: BulkAction): boolean {
  return action === "rename" || action === "copy" || action === "move" || action === "restore";
}

export function leavesBehind(action: BulkAction): boolean {
  return action === "rename" || action === "move";
}

function target(job: BulkJob, libraries: Map<number, MediaLibrary>): string {
  if (job.target_media_library_id == null) return "";
  return ` to ${libraries.get(job.target_media_library_id)?.name ?? "another Media library"}`;
}

/** "Rename 2,994 Holdings", "Copy 24 Holdings to Car". */
export function bulkTitle(job: BulkJob, libraries: Map<number, MediaLibrary>): string {
  return `${words[job.action].verb} ${holdings(job.counts.holdings)}${target(job, libraries)}`;
}

/** "Renaming 2,994 Holdings", for the status bar. */
export function bulkRunning(job: BulkJob, libraries: Map<number, MediaLibrary>): string {
  return `${words[job.action].ing} ${holdings(job.counts.holdings)}${target(job, libraries)}`;
}

/** The execute button: "Rename 2,980 Holdings". */
export function executeLabel(action: BulkAction, count: number): string {
  return `${words[action].verb} ${holdings(count)}`;
}

/** Whether it hasn't ended. */
export function isActive(job: BulkJob): boolean {
  return job.state !== "finished" && job.state !== "cancelled";
}

/** How many of its executed items have ended, and of how many. */
export function executed(job: BulkJob): { ended: number; of: number } {
  const c = job.counts;
  const ended = c.succeeded + c.failed + c.refused;
  return { ended, of: ended + c.queued + c.running + (job.state === "executing" ? c.planned : 0) };
}

/** Its items that didn't do what was asked: failed or refused. */
export function notDone(job: BulkJob): number {
  return job.counts.failed + job.counts.refused;
}

export const leftBehindNames = {
  leave: "leave them where they are",
  bring: "bring them along, as the Holdings' Extra files",
  trash: "put them in the library's trash",
} as const;
