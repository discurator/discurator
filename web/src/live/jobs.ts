// Keeping job lists current from `job_changed` without refetching them for
// every event. A running job sends one per operation, tens a second, and
// each carries the job's state, progress, kind, Agent and library: enough to
// patch its row where a list has it, and to tell whether a list it isn't in
// should have it.
//
// Events are gathered and applied a few times a second. Then, for every
// cached page of `GET /api/jobs`:
//
// - a row the page has is patched in place, and the page is refetched only
//   when the job's state changed (it may have left the list, and its times
//   and `error` changed with it);
// - a job the page hasn't got makes it refetch only when the job may have
//   joined or left the list: when the job's state went from one the list
//   doesn't take to one it does, or the other way, or when it is a job this
//   client hasn't seen before. A running job on another page, or one the
//   list doesn't take, changes nothing.
//
// A cached job (`GET /api/jobs/{id}`) is patched, and never refetched: its
// plan, up to 12 MiB, doesn't change. A view of a running job follows its
// results instead (`GET /api/jobs/{id}/results`, `jobResultsOptions`),
// which is refetched here, and fetches only the results it hasn't got. Its
// summary alone (`limit=0`) is patched like a row, and refetched only when
// the job's state changes. Its log goes stale, to be fetched again when it
// is next shown; an open log follows itself (`useJobLog`).

import type { Query, QueryClient } from "@tanstack/react-query";

import type { Job, JobPage, JobResults, JobState, ListJobsData, LiveEvent } from "@/client";
import { matches } from "@/components/jobs/jobs";
import { on } from "@/live/invalidations";
import { markStale } from "@/live/stale";

type JobChanged = Extract<LiveEvent, { type: "job_changed" }>;

/** How often gathered events are applied. */
export const applyEveryMs = 250;

/** Each job's state as this client last heard it. */
const known = new Map<number, JobState>();
/** The events not applied yet, the latest per job, and the state before them. */
const pending = new Map<number, { before: JobState | undefined; event: JobChanged }>();
let timer: ReturnType<typeof setTimeout> | undefined;

export function jobChanged(cache: QueryClient, event: JobChanged) {
  const waiting = pending.get(event.job_id);
  if (waiting) waiting.event = event;
  else {
    // Only from events heard: a list that has the job may have been read
    // after it changed, and another list without it before (#313).
    const before = known.get(event.job_id);
    pending.set(event.job_id, { before, event });
  }
  known.set(event.job_id, event.state);
  timer ??= setTimeout(() => apply(cache), applyEveryMs);
}

function apply(cache: QueryClient) {
  timer = undefined;
  const batch = [...pending.values()];
  pending.clear();

  for (const query of cache.getQueryCache().findAll({ queryKey: on("listJobs") })) {
    const params = keyOf(query).query as ListJobsData["query"];
    const page = query.state.data as JobPage | undefined;
    let jobs = page?.jobs;
    let stale = false;
    // A job that is retried, or done again on the same Holding, supersedes
    // a failure it doesn't share a row with: a list by `superseded` goes
    // stale whenever any job's state changes (#1096).
    if (params?.superseded !== undefined && batch.some(({ before, event }) => before !== event.state)) stale = true;
    for (const { before, event } of batch) {
      const now = matches(params, event);
      const row = jobs?.findIndex((job) => job.id === event.job_id) ?? -1;
      if (jobs && row >= 0) {
        if (jobs[row].state !== event.state) stale = true;
        jobs = jobs.map((job, i) => (i === row ? { ...job, ...progress(event) } : job));
      } else {
        const was = before === undefined ? undefined : matches(params, { ...event, state: before });
        if (was !== now) stale = true;
      }
    }
    if (page && jobs && jobs !== page.jobs) {
      cache.setQueryData<JobPage>(query.queryKey, { ...page, jobs });
    }
    if (stale) void markStale(cache, { queryKey: query.queryKey, exact: true });
  }

  for (const { event } of batch) {
    for (const query of cache.getQueryCache().findAll({ queryKey: on("getJob", event.job_id) })) {
      const job = query.state.data as Job | undefined;
      if (job) cache.setQueryData<Job>(query.queryKey, { ...job, ...progress(event) });
    }
    for (const query of cache
      .getQueryCache()
      .findAll({ queryKey: on("getJobResults", event.job_id) })) {
      const data = query.state.data as JobResults | undefined;
      const summaryOnly = (keyOf(query).query as { limit?: number } | undefined)?.limit === 0;
      if (data) {
        cache.setQueryData<JobResults>(query.queryKey, {
          ...data,
          job: { ...data.job, ...progress(event) },
        });
      }
      if (!summaryOnly || !data || data.job.state !== event.state) {
        // Not cancelling a fetch under way: it fetches only what is new.
        void cache.invalidateQueries(
          { queryKey: query.queryKey, exact: true },
          { cancelRefetch: false },
        );
      }
    }
    void cache.invalidateQueries({ queryKey: on("getJobLog", event.job_id), refetchType: "none" });
  }

  // A library's Holdings list their jobs not ended yet (#502): one that is
  // queued or ends changes their rows, its progress doesn't.
  const libraries = new Set(
    batch
      .filter(({ before, event }) => before !== event.state && event.media_library_id != null)
      .map(({ event }) => event.media_library_id!),
  );
  for (const library of libraries) {
    void markStale(cache, { queryKey: on("listMediaLibraryHoldings", library) });
  }
}

function progress(event: JobChanged) {
  return {
    state: event.state,
    done: event.done,
    total: event.total,
    cancel_requested: event.cancel_requested,
    stopped_by: event.stopped_by,
    corrupted: event.corrupted,
  };
}

function keyOf(query: Query): { query?: unknown } {
  return (query.queryKey[0] ?? {}) as { query?: unknown };
}

/** Forget what was heard: after a `resync`, when every list is fetched again. */
export function forgetJobs() {
  known.clear();
  pending.clear();
  if (timer) clearTimeout(timer);
  timer = undefined;
}
