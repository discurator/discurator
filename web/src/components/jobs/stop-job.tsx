// Stopping a job (#1221), from its row and its log Sheet: it asks first, with
// what happens to the files. A Scan loses nothing, so it doesn't ask.

import { useMutation } from "@tanstack/react-query";
import { toast } from "kumimono";
import { type ReactNode, useState } from "react";

import type { JobSummary } from "@/client";
import { cancelJobMutation } from "@/client/@tanstack/react-query.gen";
import { StopConfirm } from "@/components/stop-confirm";
import { isAdminOnly } from "@/lib/admin";
import { errorMessage } from "@/lib/format";

/** "Stop Job", or "Stop Scan" for a Scan's. */
export function stopLabel(job: Pick<JobSummary, "kind">): string {
  return asks(job) ? "Stop Job" : "Stop Scan";
}

/** Whether stopping it can leave some of its work undone, and so asks and is marked as destructive. */
export function asks(job: Pick<JobSummary, "kind">): boolean {
  return job.kind !== "library_scan";
}

/** Stop a job, asking first where it should: `confirm` goes beside what calls `stop`. */
export function useStopJob(): { stop: (job: JobSummary) => void; pending: boolean; confirm: ReactNode } {
  const [asked, setAsked] = useState<JobSummary>();
  const [open, setOpen] = useState(false);
  const request = useMutation({
    ...cancelJobMutation(),
    onSettled: () => setOpen(false),
    onError: (error) =>
      !isAdminOnly(error) && toast.danger("The Job didn't stop", { description: errorMessage(error) }),
  });
  const send = (job: JobSummary) => request.mutate({ path: { id: job.id } });
  return {
    stop: (job) => {
      if (!asks(job)) return send(job);
      setAsked(job);
      setOpen(true);
    },
    pending: request.isPending,
    confirm: (
      <StopConfirm
        what="Job"
        description={asked && consequence(asked)}
        open={open}
        onOpenChange={setOpen}
        busy={request.isPending}
        onConfirm={() => asked && send(asked)}
      />
    ),
  };
}

/** What happens to the files. */
function consequence(job: JobSummary): string {
  if (job.state !== "running") return "It hasn't started, so no file changes.";
  switch (job.kind) {
    case "transfer_upload":
    case "transfer_download":
      return `${stopsPartWay} What it has done stays done, and its Transfer carries on from there with another Job.`;
    case "mirror_holding":
      return `${stopsAfterOperation} ${stopsPartWay} What it has done stays done, and the Mirror carries on from there after ten minutes.`;
    default:
      return `${stopsAfterOperation} What it has done to the files stays done, and the rest stay as they are.`;
  }
}

const stopsAfterOperation = "It stops after the operation it's in.";
const stopsPartWay = "A file on its way between Agents stops part way.";
