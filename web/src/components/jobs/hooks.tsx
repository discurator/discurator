import { type QueryClient, queryOptions, useQuery, useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { useCallback, useEffect, useMemo, useRef } from "react";

import {
  type Agent,
  getJobLog,
  getJobResults,
  type JobLogEntry,
  type JobResults,
  type MediaLibrary,
} from "@/client";
import {
  getJobLogOptions,
  getJobResultsOptions,
  listAgentsOptions,
  listJobsOptions,
  listMediaLibrariesOptions,
} from "@/client/@tanstack/react-query.gen";
import { code, FactsLine } from "@/components/catalogue/facts";
import type { StatusTask } from "@/components/status-bar/tasks";
import { formatNumber } from "@/lib/format";
import { useLiveEvent } from "@/live/live-updates";

import { activeQuery, jobName, progressOf } from "./jobs";

/** Every Agent by id; `online` stays current through `agent_online` and `agent_offline`. */
export function useAgents(): Map<number, Agent> {
  const { data } = useQuery(listAgentsOptions());
  return useMemo(() => new Map((data ?? []).map((a) => [a.id, a])), [data]);
}

export function useMediaLibraries(): Map<number, MediaLibrary> {
  const { data } = useQuery(listMediaLibrariesOptions());
  return useMemo(() => new Map((data ?? []).map((l) => [l.id, l])), [data]);
}

/** The most results the server answers at once (`jobs::RESULTS_LIMIT_MAX`). */
const resultsPage = 1000;

/**
 * A job without its plan, and how each of its operations ended, followed:
 * the first fetch gets every result so far, a page at a time, and each
 * fetch after that only the results after the last one there is. Results
 * never change once recorded, so `live/jobs.ts` refetches this on every
 * `job_changed` and only what is new comes. The plan (`getJob`) is never
 * fetched again: it doesn't change.
 */
export function jobResultsOptions(cache: QueryClient, id: number) {
  const { queryKey } = getJobResultsOptions({ path: { id } });
  return queryOptions({
    queryKey,
    queryFn: async ({ signal }): Promise<JobResults> => {
      const had = cache.getQueryData<JobResults>(queryKey);
      let results = had?.results ?? [];
      for (;;) {
        const after = results.at(-1)?.operation;
        const { data } = await getJobResults({
          path: { id },
          query: after == null ? undefined : { after },
          signal,
          throwOnError: true,
        });
        results = [...results, ...data.results];
        if (data.results.length < resultsPage) return { job: data.job, results };
      }
    },
  });
}

/** A job and its results, following it while it runs (`jobResultsOptions`). */
export function useJobResults(id: number | undefined) {
  const cache = useQueryClient();
  return useQuery({ ...jobResultsOptions(cache, id ?? 0), enabled: id != null });
}

/**
 * Where a job is, without its plan or results (`GET /api/jobs/{id}/results`
 * with `limit=0`), for a job that isn't in any list at hand. `live/jobs.ts`
 * keeps it current.
 */
export function useJobSummary(id: number | undefined, enabled: boolean) {
  return useQuery({
    ...getJobResultsOptions({ path: { id: id ?? 0 }, query: { limit: 0 } }),
    enabled: enabled && id != null,
    select: (data) => data.job,
  });
}

/** Lines are fetched at most this often while a job runs. */
const followEveryMs = 500;

/**
 * A job's log, following it while it runs: each `job_changed` for the job
 * fetches only the lines after the last one there is (`after`), at most
 * twice a second, and appends them.
 */
export function useJobLog(id: number | undefined) {
  const cache = useQueryClient();
  const options = getJobLogOptions({ path: { id: id ?? 0 } });
  const query = useQuery({ ...options, enabled: id != null });
  const busy = useRef(false);
  const again = useRef(false);
  const current = useRef(id);
  useEffect(() => {
    current.current = id;
  });

  const follow = useCallback(async () => {
    if (busy.current) {
      again.current = true;
      return;
    }
    busy.current = true;
    try {
      do {
        again.current = false;
        const jobId = current.current;
        if (jobId == null) return;
        const key = getJobLogOptions({ path: { id: jobId } }).queryKey;
        // The first fetch may be under way; the lines after it are the new ones.
        const lines = await cache.ensureQueryData(getJobLogOptions({ path: { id: jobId } }));
        const last = lines.at(-1)?.id;
        const { data } = await getJobLog({
          path: { id: jobId },
          query: last == null ? undefined : { after: last },
          throwOnError: true,
        });
        if (data.length) {
          cache.setQueryData<JobLogEntry[]>(key, (old) => {
            const end = old?.at(-1)?.id ?? -Infinity;
            return [...(old ?? []), ...data.filter((line) => line.id > end)];
          });
        }
        await new Promise((resolve) => setTimeout(resolve, followEveryMs));
      } while (again.current);
    } catch {
      // The next event tries again.
    } finally {
      busy.current = false;
    }
  }, [cache]);

  useLiveEvent("job_changed", (event) => {
    if (event.job_id === current.current) void follow();
  });
  return query;
}

/** The status bar's jobs: every job not finished yet, with its Log. */
export function useJobTasks(): StatusTask[] {
  const { data } = useQuery(listJobsOptions({ query: activeQuery }));
  const agents = useAgents();
  const libraries = useMediaLibraries();
  const navigate = useNavigate();
  return (data?.jobs ?? []).map((job) => {
    const agent = agents.get(job.agent_id);
    const library = job.media_library_id == null ? undefined : libraries.get(job.media_library_id);
    const where = [
      library?.name,
      agent && (agent.online ? code(agent.name) : <>waiting for {code(agent.name)}</>),
      job.state === "running" && `${formatNumber(job.done)} of ${formatNumber(job.total)}`,
    ];
    return {
      id: `job-${job.id}`,
      kind: "job",
      label: jobName(job),
      context: <FactsLine parts={where} />,
      state: job.state === "running" ? "running" : "queued",
      progress: job.state === "running" ? progressOf(job) : undefined,
      action: {
        label: "Log",
        icon: "log",
        onSelect: () => void navigate({ to: "/jobs", search: { job: job.id } }),
      },
    };
  });
}
