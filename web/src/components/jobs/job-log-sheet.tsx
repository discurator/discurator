// A job's log Sheet (design: "Jobs · log Sheet"): what happened in plain
// words, its progress, and its log, following the job while it runs.

import {
  Button,
  Code,
  Log,
  Notice,
  ProgressBar,
  RetryButton,
  Sheet,
  ShowAllButton,
  Stack,
  Subheading,
  Text,
  TextButton,
  ToneText,
} from "kumimono";
import { Clock } from "lucide-react";
import { useEffect, useMemo, useState } from "react";

import type { JobLogEntry, JobSummary, OperationResult } from "@/client";
import { FactsLine } from "@/components/catalogue/facts";
import { useIsAdmin } from "@/lib/admin";
import { errorMessage, formatNumber } from "@/lib/format";
import { stoppedWord } from "@/lib/stopped";
import { useStored } from "@/lib/stored";

import { useJobLog, useJobResults } from "./hooks";
import { type Lookups, stopWord, unfinished, useRetryJob } from "./job-table";
import {
  duration,
  firstNotDone,
  isRunning,
  jobName,
  type JobStatus,
  jobStatus,
  progressOf,
  retryable,
  shortTime,
  stateOf,
  stoppable,
  wentOn,
} from "./jobs";
import { StateBadge, states } from "./states";
import { asks, useStopJob } from "./stop-job";

export function JobLogSheet({
  job,
  open,
  lookups,
  onClose,
  onOpen,
}: {
  /** The job, once its summary is at hand. */
  job: JobSummary | undefined;
  open: boolean;
  lookups: Lookups;
  onClose: () => void;
  /** Show another job's log instead: the one it retries, or its retry. */
  onOpen: (id: number) => void;
}) {
  // The one that closes stays as it was until it's gone.
  const [last, setLast] = useState(job);
  if (open && job !== last) setLast(job);
  const shown = open ? job : last;
  const admin = useIsAdmin();
  const stop = useStopJob();
  const retry = useRetryJob(onOpen);
  const results = useJobResults(shown?.id).data?.results ?? [];
  const status = shown && jobStatus(shown, lookups.agents.get(shown.agent_id)?.online);
  const library =
    shown?.media_library_id == null ? undefined : lookups.libraries.get(shown.media_library_id);

  return (
    <Sheet
      open={open}
      onOpenChange={(next) => !next && onClose()}
      back="Jobs"
      title={shown ? [jobName(shown), library?.name].filter(Boolean).join(" · ") : "Job"}
      badges={
        status && <StateBadge state={stateOf(status, shown)} />
      }
      detail={shown ? <Where job={shown} lookups={lookups} /> : "Loading the Job…"}
      cancel={false}
      action={
        !shown || !admin ? undefined : unfinished(shown) ? (
          <Button
            icon="stop"
            variant={asks(shown) ? "danger-subtle" : "outline"}
            disabled={!stoppable(shown) || stop.pending}
            onClick={() => stop.stop(shown)}
          >
            {stopWord(shown)}
          </Button>
        ) : retryable(shown) ? (
          <Button
            icon="retry"
            variant="primary"
            busy={retry.isPending}
            onClick={() => retry.mutate({ path: { id: shown.id } })}
          >
            {`Retry from operation ${formatNumber(firstNotDone(shown, results))}`}
          </Button>
        ) : undefined
      }
    >
      {shown && status && (
        <>
          <Summary
            job={shown}
            status={status}
            agentName={lookups.agents.get(shown.agent_id)?.name}
            went={wentOn(shown, results)}
          />
          {isRunning(status) && (
            <ProgressBar
              label="Operations"
              value={progressOf(shown)}
              amount={`${formatNumber(shown.done)} of ${formatNumber(shown.total)}`}
            />
          )}
          <Retries job={shown} onOpen={onOpen} />
          <Results key={`results-${shown.id}`} id={shown.id} />
          <JobLog key={shown.id} job={shown} />
          {stop.confirm}
        </>
      )}
    </Sheet>
  );
}

/** "on nas · started 21:02 · ran 3 min 5 s", counting while it runs. */
function Where({ job, lookups }: { job: JobSummary; lookups: Lookups }) {
  const agent = lookups.agents.get(job.agent_id);
  const now = useNow(job.state === "running");
  if (!agent && !job.started_at) return `Job ${job.id}`;
  const parts = [
    agent && (
      <>
        on <Code>{agent.name}</Code>
      </>
    ),
    job.started_at && `started ${shortTime(job.started_at)}`,
    job.started_at &&
      `ran ${duration(new Date(job.finished_at ?? now).getTime() - new Date(job.started_at).getTime())}`,
  ];
  return <FactsLine parts={parts} />;
}

const logTones = { info: undefined, warning: "warning", error: "danger" } as const;

const isBoolean = (value: unknown): value is boolean => typeof value === "boolean";

function JobLog({ job }: { job: JobSummary }) {
  const log = useJobLog(job.id);
  const [newestFirst, setNewestFirst] = useStored("discurator.jobs.newest-first", true, isBoolean);
  const lines = useMemo(
    () =>
      (log.data ?? []).map((line: JobLogEntry) => ({
        id: line.id,
        time: line.at,
        tone: logTones[line.level],
        message: line.message,
      })),
    [log.data],
  );
  if (log.isError) {
    return (
      <Notice
        tone="danger"
        title="Couldn't load the log"
        actions={<RetryButton onClick={() => void log.refetch()} busy={log.isFetching} />}
      >
        {errorMessage(log.error)}
      </Notice>
    );
  }
  return (
    <Log
      label="Job log"
      lines={lines}
      running={job.state === "running"}
      newestFirst={newestFirst}
      onNewestFirstChange={setNewestFirst}
      loading={log.isPending}
      fill
    />
  );
}

/** Which job this one retries, and which retries it, to go to. */
function Retries({ job, onOpen }: { job: JobSummary; onOpen: (id: number) => void }) {
  const { retry_of: before, retried_by: after } = job;
  if (before == null && after == null) return null;
  return (
    <Text size="small" muted>
      {before != null && (
        <>
          Retries <TextButton onClick={() => onOpen(before)}>Job {before}</TextButton>
        </>
      )}
      {before != null && after != null && " · "}
      {after != null && (
        <>
          Retried as <TextButton onClick={() => onOpen(after)}>Job {after}</TextButton>
        </>
      )}
    </Text>
  );
}

/** The most notable results the Sheet lists, the latest, and how many of them before it's asked for the rest. */
const notableMost = 20;
const notableShown = 3;

/**
 * The results worth reading, followed while the job runs: operations that
 * weren't done, and those done with a note (a folder that was there
 * already, one kept because it wasn't empty).
 */
function Results({ id }: { id: number }) {
  const { data } = useJobResults(id);
  const [all, setAll] = useState(false);
  const notable = (data?.results ?? []).filter(
    (r) => r.outcome.status !== "done" || r.outcome.note,
  );
  if (notable.length === 0) return null;
  const noted = notable.filter((r) => r.outcome.status === "done").length;
  const problems = notable.length - noted;
  const counts = [
    noted && `${formatNumber(noted)} done with a note`,
    problems && `${formatNumber(problems)} not done`,
  ].filter(Boolean);
  const latest = notable.slice(-notableMost);
  return (
    <Stack gap="title">
      <Subheading level={3}>{counts.join(" · ")}</Subheading>
      {latest.slice(all ? 0 : -notableShown).map((result) => (
        <ResultLine key={result.operation} result={result} />
      ))}
      {all && notable.length > notableMost && (
        <Text size="small" muted>
          The latest {notableMost} of {formatNumber(notable.length)}.
        </Text>
      )}
      <ShowAllButton total={latest.length} limit={notableShown} open={all} onOpenChange={setAll} />
    </Stack>
  );
}

/** How an operation that wasn't done ended: one whose audio would have changed says so in its message. */
const outcomes = { refused: states.refused, corrupted: states.failed, failed: states.failed } as const;

function ResultLine({ result }: { result: OperationResult }) {
  const { outcome } = result;
  const operation = <ToneText tone="neutral">operation {result.operation}</ToneText>;
  if (outcome.status === "done") {
    return (
      <Text mono>
        {operation} {outcome.note}
      </Text>
    );
  }
  // A newer server's status isn't here yet, though the type says it is.
  const { word, tone } = outcomes[outcome.status] ?? states.failed;
  return (
    <Text mono>
      {operation} <ToneText tone={tone}>{`${word}: ${outcome.message}`}</ToneText>
    </Text>
  );
}

/** What happened, in plain words, and what to do about it. */
function Summary({
  job,
  status,
  agentName,
  went,
}: {
  job: JobSummary;
  status: JobStatus;
  agentName: string | undefined;
  /** It went on past what it couldn't do, as one that only checks files does. */
  went: boolean;
}) {
  const agent = agentName ?? "Its Agent";
  const done = `${formatNumber(job.done)} of ${formatNumber(job.total)} operations`;
  switch (status) {
    case "failed":
      if (went) {
        return (
          <Notice tone="danger" title={`The Job did ${done}`} message={job.error ?? undefined}>
            It went on past what it couldn't do. Once the cause is fixed, a retry starts from the first of those.
          </Notice>
        );
      }
      return (
        <Notice
          tone="danger"
          title={
            job.corrupted ? "Writing a file would have changed its audio" : `The Job stopped after ${done}`
          }
          message={job.error ?? undefined}
        >
          {job.corrupted ? "That file was left as it was. " : "The operations before it are done. "}
          Every operation checks what it expects to find first, so once the cause is fixed, retrying from where it
          stopped is safe.
        </Notice>
      );
    case "waiting":
      return (
        <Notice tone="warning" icon={Clock} title={`Waiting for ${agent}`}>
          {agent} is offline. The Job starts when it connects again.
        </Notice>
      );
    case "stopping":
      return (
        <Notice icon="stop" title="Stopping">
          The Job stops after the operation it is in, or part way through a file on its way between Agents.
        </Notice>
      );
    case "cancelled":
      return (
        <Notice icon="stop" title={`${stoppedWord(job.stopped_by)} after ${done}`}>
          Its log says where it stopped.
        </Notice>
      );
    case "succeeded":
      return <Notice tone="success" title={`${states.done.word}: ${done}`} />;
    default:
      return null;
  }
}

/** The time, ticking every second while `ticking`. */
function useNow(ticking: boolean): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!ticking) return;
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, [ticking]);
  return now;
}
