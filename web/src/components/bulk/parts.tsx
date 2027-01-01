// A bulk job's state and progress, as Jobs › Bulk jobs and its page show
// them (#524).

import { ProportionBar } from "kumimono";

import type { BulkJob } from "@/client";
import { actionWords, executed, n, notDone } from "@/components/bulk/text";
import { type State, StateBadge, StateCell, states, stopped } from "@/components/jobs/states";

/** Its state. `short` leaves out "Finished" where some weren't done. */
function stateOf(job: BulkJob, short = false): State {
  const failed = notDone(job);
  switch (job.state) {
    case "surveying":
      return states.planning;
    case "planned":
      return states.dryRun;
    case "finished":
      if (failed === 0) return states.done;
      return { tone: "warning", word: `${short ? "" : "Finished: "}${n(failed)} not ${actionWords(job.action).done}` };
    case "cancelled":
      return stopped(job.stopped_by);
    default:
      return states.running;
  }
}

/** A bulk job's state at the top of its page. */
export function BulkStateBadge({ job }: { job: BulkJob }) {
  return <StateBadge state={stateOf(job)} />;
}

/** A bulk job's state in the list. */
export function BulkState({ job, short }: { job: BulkJob; short?: boolean }) {
  return <StateCell state={stateOf(job, short)} />;
}

/** "13 of 24 surveyed", "598 to fix · 14 skipped", "1,206 of 2,980 · 2 failed". */
export function progressText(job: BulkJob): string {
  const c = job.counts;
  const words = actionWords(job.action);
  const parts: string[] = [];
  switch (job.state) {
    case "surveying":
      parts.push(`${n(c.planned + c.skipped)} of ${n(c.holdings)} planned`);
      break;
    case "planned":
      parts.push(`${n(c.planned)} ${words.to}`);
      if (c.skipped) parts.push(`${n(c.skipped)} skipped`);
      break;
    case "executing":
    case "running": {
      const { ended, of } = executed(job);
      parts.push(`${n(ended)} of ${n(of)} done`);
      if (c.failed) parts.push(`${n(c.failed)} failed`);
      if (c.refused) parts.push(`${n(c.refused)} refused`);
      break;
    }
    case "finished":
      parts.push(`${n(c.succeeded)} ${words.done}`);
      if (c.failed) parts.push(`${n(c.failed)} failed`);
      if (c.refused) parts.push(`${n(c.refused)} refused`);
      break;
    case "cancelled":
      parts.push(c.succeeded ? `${n(c.succeeded)} ${words.done} before it was stopped` : "nothing done");
      break;
  }
  return parts.join(" · ");
}

/** From 0 to 1 while it runs or plans; undefined otherwise. */
export function progressOf(job: BulkJob): number | undefined {
  const c = job.counts;
  if (job.state === "surveying") return c.holdings ? (c.planned + c.skipped) / c.holdings : 0;
  if (job.state === "executing" || job.state === "running") {
    const { ended, of } = executed(job);
    return of ? ended / of : 0;
  }
  return undefined;
}

/** An executed bulk job: done, running, queued, failed and refused, as a bar with its legend. */
export function BulkProgress({ job }: { job: BulkJob }) {
  const c = job.counts;
  return (
    <ProportionBar
      label="How far it is"
      legend="lines"
      segments={[
        { tone: "success", count: c.succeeded, label: actionWords(job.action).done },
        { tone: "info", count: c.running, label: "running" },
        { tone: "neutral", count: c.queued + (job.state === "executing" ? c.planned : 0), label: "queued" },
        { tone: "danger", count: c.failed, label: "failed" },
        { tone: "warning", count: c.refused, label: "refused" },
        { tone: "neutral", count: c.cancelled, label: "stopped" },
      ]}
    />
  );
}
