// What the status bar shows: every running operation (Rip sessions, Media
// library scans, transfers, jobs, a Link search, a Fill-in pull), and what
// waits for an Administrator (what schedules found, a dry run before a Mirror
// starts, what's wrong with a Mirror, automatic jobs that failed). Each kind of
// operation has a source, a hook that returns its tasks from the cache and
// the live event stream (`useLiveEvent`), never by polling. To add one, write
// the hook and list it in `sources`.

import type { IconSource } from "kumimono";
import type { ReactNode } from "react";

import { useBulkTasks } from "@/components/bulk/tasks";
import { useFillInTasks } from "@/components/fill-in/fill-in";
import { useAutomaticFailureTasks } from "@/components/jobs/failure-tasks";
import { useJobTasks } from "@/components/jobs/hooks";
import { useDryRunTasks } from "@/components/media-libraries/dry-run-tasks";
import { useMirrorTasks } from "@/components/media-libraries/mirror-tasks";
import { useScheduleTasks } from "@/components/media-libraries/schedule-tasks";
import { useLinkSearchTasks } from "@/components/suggested-links/link-search";
import { useRipTasks } from "@/components/ripping/sessions";
import { useTransferTasks } from "@/components/transfers/tasks";

export type StatusTask = {
  /** Unique across every source: `job-12`, `rip-3`. */
  id: string;
  kind: "rip" | "scan" | "transfer" | "job";
  /** What is happening: "Ripping Winter Standards". */
  label: string;
  /** Where: "desk · Drive 1 · Track 7 of 12". */
  context?: ReactNode;
  /** `waiting` is waiting for the User, and the Kit's status bar puts it first. */
  state: "waiting" | "running" | "queued";
  /** From 0 to 1, when known. */
  progress?: number;
  /** The row's one action: Decide, Open, Stop, Log. */
  action?: { label: string; icon?: IconSource; href?: "/releases" | "/artists" | "/suggested-links"; onSelect?: () => void };
};

/**
 * The sources. A fixed list, so calling each hook in order on every render
 * keeps the rules of hooks.
 */
const sources: Array<() => StatusTask[]> = [
  useRipTasks,
  useScheduleTasks,
  useDryRunTasks,
  useMirrorTasks,
  useAutomaticFailureTasks,
  useBulkTasks,
  useTransferTasks,
  useJobTasks,
  useLinkSearchTasks,
  useFillInTasks,
];

export function useStatusTasks(): StatusTask[] {
  const tasks: StatusTask[] = [];
  for (const useSource of sources) tasks.push(...useSource());
  return tasks;
}
