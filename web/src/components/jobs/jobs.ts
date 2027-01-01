// What the Jobs screen, its log Sheet and the status bar share: the URL's
// state, what each tab lists, the words for kinds and states, and reading a
// job's log.

import type { JobKind, JobState, JobSummary, ListJobsData, OperationResult } from "@/client";
import { clock, daysSince, shortDay } from "@/lib/format";
import { pageSizeOf } from "@/lib/list-views";

import { type State, states, stopped } from "./states";
import { validateWorkSearch, workQuery, type WorkSearch } from "./work-filters";

export type JobsTab = "active" | "finished" | "failed" | "all";

export const tabs: readonly JobsTab[] = ["active", "finished", "failed", "all"];

export const tabNames: Record<JobsTab, string> = {
  active: "Active",
  finished: "Finished",
  failed: "Failed",
  all: "All",
};

/** A tab as a URL has it: Active is left out. */
export function tabOf(raw: unknown): JobsTab | undefined {
  return tabs.includes(raw as JobsTab) && raw !== "active" ? (raw as JobsTab) : undefined;
}

/** The four tabs as a quick filter's choices, on Jobs, Bulk jobs and Transfers alike. */
export function tabChoices(counts: Partial<Record<JobsTab, number>>) {
  return tabs.map((value) => ({ value, label: tabNames[value], count: counts[value] || undefined }));
}

/** An empty tab's title: "No Transfers running", "No Bulk jobs yet". */
export function emptyTitle(what: string, tab: JobsTab): string {
  return `No ${what} ${{ active: "running", finished: "finished", failed: "failed", all: "yet" }[tab]}`;
}

/** The states each tab lists; All lists every state, planned included. */
export const tabStates: Record<JobsTab, JobState[]> = {
  active: ["queued", "running"],
  finished: ["succeeded", "cancelled"],
  failed: ["failed"],
  all: [],
};

export type JobsSearch = WorkSearch & {
  /** Active if left out. */
  tab?: JobsTab;
  kind?: JobKind[];
  /** Only those retried or done again since (`true`), or only those not (`false`): the failures that still matter. */
  superseded?: boolean;
  /** 1-based. */
  page?: number;
  /** Items per page, overriding the User's for a shared link. */
  size?: number;
  /** The job whose log Sheet is open. */
  job?: number;
};

/** Jobs asked for where the list isn't paged: the active ones, all over the app. */
const unpagedLimit = 50;

export function validateSearch(raw: Record<string, unknown>): JobsSearch {
  // A link or a saved view from before Started by had three choices (#1233).
  const automatic = yesNo(raw.automatic);
  const started_by =
    raw.started_by ?? (automatic === undefined ? undefined : automatic ? ["server"] : ["user", "schedule"]);
  const search: JobsSearch = validateWorkSearch({ ...raw, started_by });
  const tab = tabOf(raw.tab);
  if (tab) search.tab = tab;
  const kind = (Array.isArray(raw.kind) ? raw.kind : raw.kind == null ? [] : [raw.kind]).filter(
    (k): k is JobKind => typeof k === "string" && /^[a-z_]{1,40}$/.test(k),
  );
  if (kind.length) search.kind = kind.slice(0, 20);
  const superseded = yesNo(raw.superseded);
  if (superseded !== undefined) search.superseded = superseded;
  if (isId(raw.page) && raw.page > 1) search.page = raw.page;
  if (isId(raw.job)) search.job = raw.job;
  const size = pageSizeOf(raw.size);
  if (size) search.size = size;
  return search;
}

function yesNo(v: unknown): boolean | undefined {
  if (v === true || v === "true") return true;
  if (v === false || v === "false") return false;
  return undefined;
}

function isId(v: unknown): v is number {
  return typeof v === "number" && Number.isInteger(v) && v > 0;
}

type JobsQuery = NonNullable<ListJobsData["query"]>;

/** The filters a tab's list takes. */
export type JobsFilters = Omit<JobsSearch, "tab" | "page" | "size" | "job">;

/** `GET /api/jobs`' query for a tab, with the list's filters and its order. */
export function listQuery(
  tab: JobsTab,
  filters: JobsFilters,
  limit = unpagedLimit,
  offset = 0,
): JobsQuery {
  const query: JobsQuery = { ...workQuery(filters), order: filters.order, limit };
  if (offset) query.offset = offset;
  if (tabStates[tab].length) query.state = tabStates[tab];
  if (filters.kind?.length) query.kind = filters.kind;
  if (filters.superseded !== undefined) query.superseded = filters.superseded;
  return query;
}

/** The jobs not finished yet, newest first: the status bar's, and Active's first page. */
export const activeQuery: JobsQuery = listQuery("active", {});

/**
 * Whether a job of this kind, Agent, library and state is one `query`
 * lists: a `job_changed` carries those, so a list can tell whether a job it
 * hasn't got belongs in it. An event doesn't say who made the job or what it
 * is about, so a job is taken to match `started_by`, `automatic` and `q`
 * whatever they are; and whether a job is superseded
 * changes with other jobs, which `live/jobs.ts` sees to.
 */
export function matches(
  query: JobsQuery | undefined,
  job: { kind: JobKind; agent_id: number; media_library_id?: number | null; state: JobState },
): boolean {
  if (!query) return true;
  if (query.agent_id != null && query.agent_id !== job.agent_id) return false;
  if (query.media_library_id != null && query.media_library_id !== job.media_library_id) {
    return false;
  }
  if (query.kind?.length && !query.kind.includes(job.kind)) return false;
  if (query.state?.length && !query.state.includes(job.state)) return false;
  // `corrupted` can only become true, and only through an event that also
  // carries it; such a list refetches when a row's state changes anyway.
  return true;
}

// Every kind the server has: a kind added to `JobKind` without a name here
// fails the build (#1116).
const kindNames: Record<JobKind, string> = {
  manual: "File operations",
  finish_rip: "Finish Rip",
  discard_rip: "Discard Rip",
  holding_cover: "Write cover",
  holding_verify: "Verify files",
  holding_loudness: "Measure loudness",
  holding_replay_gain: "Write ReplayGain",
  remove_holding: "Remove Holding",
  empty_trash: "Empty trash",
  holding_retag: "Rewrite tags",
  holding_rename: "Rename files",
  settle_cut_off: "Check an interrupted Job",
  library_scan: "Scan Media library",
  holding_rip_check: "Check imported Rips",
  bulk_survey: "Survey folders",
  transfer_copy: "Copy to another Media library",
  transfer_upload: "Send to the server",
  transfer_download: "Fetch from the server",
  transfer_clear_spool: "Clear a delivered Rip",
  transfer_clear_parts: "Clear unfinished files",
  mirror_holding: "Keep a Mirror in step",
  mirror_removal: "Remove from a Mirror",
  follow_dry_run: "Read a folder for a Mirror",
};

/** What a job is for, in words. A kind this build doesn't know is spelled out. */
export function kindName(kind: JobKind): string {
  // A newer server's kind isn't in `JobKind` yet, though the type says it is.
  const name = kindNames[kind] as string | undefined;
  if (name) return name;
  const words = kind.replaceAll("_", " ");
  return words.charAt(0).toUpperCase() + words.slice(1);
}

/** A job's name, saying when a library's schedule made it (#504): "Scheduled Scan", "Scheduled Verify". */
export function jobName(job: { kind: JobKind; scheduled?: boolean }): string {
  if (job.scheduled && job.kind === "library_scan") return "Scheduled Scan";
  if (job.scheduled && job.kind === "holding_verify") return "Scheduled Verify";
  return kindName(job.kind);
}

/** The kinds the Type filter offers: every one this build knows. */
export const knownKinds = Object.keys(kindNames) as JobKind[];

/** Where a job is, as its row says it. */
export type JobStatus =
  | "planned"
  | "queued"
  | "waiting"
  | "running"
  | "stopping"
  | "succeeded"
  | "failed"
  | "cancelled";

/** A Job's state as its row and its log say it. */
export function stateOf(status: JobStatus, job: Pick<JobSummary, "stopped_by">): State {
  switch (status) {
    case "waiting":
      return states.waitingForAgent;
    case "succeeded":
      return states.done;
    case "cancelled":
      return stopped(job.stopped_by);
    default:
      return states[status];
  }
}

/** Whether it's carrying out operations now. */
export function isRunning(status: JobStatus): boolean {
  return status === "running" || status === "stopping";
}

/**
 * A job's state, and what else the User needs to know: a queued job whose
 * Agent is offline is waiting for it, and a running one asked to stop is
 * stopping.
 */
export function jobStatus(
  job: Pick<JobSummary, "state" | "cancel_requested">,
  agentOnline: boolean | undefined,
): JobStatus {
  if (job.state === "queued" && agentOnline === false) return "waiting";
  if (job.state === "running" && job.cancel_requested) return "stopping";
  return job.state;
}

/**
 * Whether Retry applies: the job failed or was stopped with operations
 * left, in a library that is still there, and hasn't been retried (retry
 * the retry instead). One that stopped where writing would have changed a
 * file's audio would stop there again. The server says why for anything
 * else (`POST /api/jobs/{id}/retry`).
 */
export function retryable(
  job: Pick<JobSummary, "state" | "corrupted" | "retried_by" | "done" | "total" | "media_library_id">,
): boolean {
  return (
    (job.state === "failed" || job.state === "cancelled") &&
    !job.corrupted &&
    job.retried_by == null &&
    job.done < job.total &&
    job.media_library_id != null
  );
}

/**
 * The first operation that wasn't done, from which a retry starts. A job
 * that changes files stops there, so as many are done; one that only checks
 * files (a verify) goes on past it (`wentOn`).
 */
export function firstNotDone(job: Pick<JobSummary, "done">, results: OperationResult[]): number {
  return results.find((r) => r.outcome.status !== "done")?.operation ?? job.done;
}

/** Whether the job went on past an operation that wasn't done. */
export function wentOn(job: Pick<JobSummary, "done">, results: OperationResult[]): boolean {
  const last = results.at(-1);
  return last != null && last.operation > firstNotDone(job, results);
}

/** Whether Stop applies: the job hasn't finished, and nobody has asked yet. */
export function stoppable(job: Pick<JobSummary, "state" | "cancel_requested">): boolean {
  return (
    job.state === "planned" ||
    job.state === "queued" ||
    (job.state === "running" && !job.cancel_requested)
  );
}

/** "21:02" today, "12 Nov 21:02" another day this year, else with the year. */
export function shortTime(iso: string, now = new Date()): string {
  if (daysSince(iso, now) === 0) return clock(iso);
  return `${shortDay(iso, { now })} ${clock(iso)}`;
}

/** "41 s", "3 min 5 s", "2 h 4 min". */
export function duration(ms: number): string {
  const s = Math.max(0, Math.round(ms / 1000));
  if (s < 60) return `${s} s`;
  const m = Math.floor(s / 60);
  if (m < 60) return s % 60 ? `${m} min ${s % 60} s` : `${m} min`;
  const h = Math.floor(m / 60);
  return m % 60 ? `${h} h ${m % 60} min` : `${h} h`;
}

/** How far a job has got, from 0 to 1. */
export function progressOf(job: Pick<JobSummary, "done" | "total">): number {
  return job.total ? Math.min(1, job.done / job.total) : 0;
}
