// The jobs list's columns and row actions, for the Kit's `ListView`, and
// retrying a job, which its log Sheet does too. A row opens the job's log.

import { useMutation, useQueryClient } from "@tanstack/react-query";
import {
  Code,
  type ColumnChoice,
  EmptyValue,
  type ListColumn,
  MenuItem,
  Presence,
  ProgressCell,
  type RowAction,
  type RowActions,
  TimeCell,
  TitleCell,
  toast,
  VisuallyHidden,
} from "kumimono";

import type { Agent, JobSummary, MediaLibrary } from "@/client";
import { retryJobMutation } from "@/client/@tanstack/react-query.gen";
import { isAdminOnly } from "@/lib/admin";
import { errorMessage, formatNumber } from "@/lib/format";

import {
  isRunning,
  jobName,
  jobStatus,
  progressOf,
  retryable,
  stateOf,
  stoppable,
} from "./jobs";
import { StateCell, states } from "./states";
import { asks, stopLabel, type useStopJob } from "./stop-job";

export type Lookups = { agents: Map<number, Agent>; libraries: Map<number, MediaLibrary> };

/** The columns the Columns menu offers, in order. */
export const jobColumnChoices: ColumnChoice[] = [
  { id: "job", label: "Job", alwaysShown: true },
  { id: "agent", label: "Agent" },
  { id: "state", label: "State" },
  { id: "progress", label: "Progress" },
  { id: "started", label: "Started" },
];

/** On phones a row is its job over its library, its Agent and progress beneath, and its state at the end. */
export function jobColumns(lookups: Lookups, phone: boolean, onLog: (id: number) => void): ListColumn<JobSummary>[] {
  const statusOf = (job: JobSummary) => jobStatus(job, lookups.agents.get(job.agent_id)?.online);
  return [
    {
      id: "job",
      header: "Job",
      phone: "title",
      cell: (job) => (
        <TitleCell onOpen={() => onLog(job.id)} detail={targetName(job, lookups)}>
          {jobName(job)}
        </TitleCell>
      ),
    },
    {
      id: "agent",
      header: "Agent",
      // As wide as its name: the Job takes what's left (#1097).
      width: "fit",
      phone: "meta",
      cell: (job) => <AgentName agent={lookups.agents.get(job.agent_id)} />,
    },
    {
      id: "state",
      header: "State",
      width: "fit",
      phone: "status",
      cell: (job) => <StateCell state={stateOf(statusOf(job), job)} />,
    },
    {
      id: "progress",
      header: "Progress",
      width: "fit",
      phone: "meta",
      cell: (job) =>
        job.started_at != null || job.done > 0 ? (
          <ProgressCell value={progressOf(job)} ended={!isRunning(statusOf(job))}>
            {`${formatNumber(job.done)} of ${formatNumber(job.total)}`}
          </ProgressCell>
        ) : phone ? (
          "Not started"
        ) : (
          <EmptyValue />
        ),
    },
    {
      id: "started",
      header: "Started",
      width: "fit",
      cell: (job) => <TimeCell value={job.started_at} display="relative" />,
    },
  ];
}

function targetName(job: JobSummary, lookups: Lookups): string {
  if (job.media_library_id == null) return "A deleted Media library";
  return lookups.libraries.get(job.media_library_id)?.name ?? "Media library";
}

function AgentName({ agent }: { agent: Agent | undefined }) {
  if (!agent) return <>Agent</>;
  return (
    <Presence online={agent.online}>
      <Code>{agent.name}</Code>
      <VisuallyHidden> {agent.online ? "(online)" : "(offline)"}</VisuallyHidden>
    </Presence>
  );
}

/** What a row's job can do: its log, and Stop, in its More menu, or Retry. On phones they are in the log's Sheet. */
export function jobActions(
  job: JobSummary,
  {
    admin,
    stop,
    retry,
    onLog,
  }: {
    admin: boolean;
    stop: ReturnType<typeof useStopJob>;
    retry: ReturnType<typeof useRetryJob>;
    onLog: (id: number) => void;
  },
): RowActions {
  const log: RowAction = { label: "Log", icon: "log", onSelect: () => onLog(job.id) };
  if (admin && retryable(job)) {
    return {
      action: { label: "Retry", icon: "retry", onSelect: () => !retry.isPending && retry.mutate({ path: { id: job.id } }) },
      second: log,
    };
  }
  if (admin && unfinished(job)) {
    return {
      action: log,
      // A row's buttons have one look: in the menu it can be marked as what it is.
      menu: (
        <MenuItem icon="stop" danger={asks(job)} disabled={!stoppable(job) || stop.pending} onSelect={() => stop.stop(job)}>
          {stopWord(job)}
        </MenuItem>
      ),
    };
  }
  return { action: log };
}

/** Whether there is anything left to stop, or it's stopping. */
export function unfinished(job: JobSummary): boolean {
  return stoppable(job) || job.state === "running";
}

export function stopWord(job: JobSummary): string {
  return job.cancel_requested ? states.stopping.word : stopLabel(job);
}

/**
 * Retry a failed or stopped job from where it stopped: a new job, queued
 * at once, with the rest of its plan. `onRetried` gets the new job's id.
 */
export function useRetryJob(onRetried?: (id: number) => void) {
  const queryClient = useQueryClient();
  return useMutation({
    ...retryJobMutation(),
    onSuccess: (retry, { path }) => {
      // The job retried now names its retry, which no event says.
      void queryClient.invalidateQueries({ queryKey: [{ _id: "listJobs" }] });
      void queryClient.invalidateQueries({ queryKey: [{ _id: "getJobResults", path: { id: path.id } }] });
      toast.success(`Retrying as Job ${retry.id}`, {
        description: `It carries out the ${formatNumber(retry.total)} operations left.`,
      });
      onRetried?.(retry.id);
    },
    onError: (error) =>
      !isAdminOnly(error) && toast.danger("Couldn't retry the Job", { description: errorMessage(error) }),
  });
}
