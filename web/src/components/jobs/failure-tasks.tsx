// The status bar's notification of automatic jobs that failed (#1096,
// #1097): for an Administrator, while some job the server made by itself (a
// Release's retag after an edit, a cover, an Imported Rip's check, a
// Transfer's step) has failed and nothing has retried or done it again
// since, `GET /api/jobs?state=failed&started_by=server&superseded=false`. It
// stays until it is opened, as a scheduled verify's does
// (`media-libraries/schedule-tasks.ts`): Open shows those jobs and this
// browser remembers the newest it showed, so only a later failure brings it
// back. The list is live (`live/jobs.ts`), so a retry or a success that
// supersedes the last failure takes it away.

import { useQuery } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { Time } from "kumimono";
import { ListChecks } from "lucide-react";

import { listJobsOptions } from "@/client/@tanstack/react-query.gen";
import type { StatusTask } from "@/components/status-bar/tasks";
import { useIsAdmin } from "@/lib/admin";
import { formatNumber } from "@/lib/format";
import { useStored } from "@/lib/stored";

import { useMediaLibraries } from "./hooks";
import { jobName, type JobsFilters, listQuery } from "./jobs";

const seenKey = "discurator.automatic-failures-seen";

/** The failures an Administrator still needs to hear about: the newest, and how many. */
const automaticFailures: JobsFilters = { started_by: ["server"], superseded: false };

function isId(value: unknown): value is number {
  return typeof value === "number" && Number.isInteger(value) && value >= 0;
}

export function useAutomaticFailureTasks(): StatusTask[] {
  const admin = useIsAdmin();
  const libraries = useMediaLibraries();
  const navigate = useNavigate();
  // The newest failure Open showed.
  const [seen, setSeen] = useStored<number>(seenKey, 0, isId);
  const failures = useQuery({ ...listJobsOptions({ query: listQuery("failed", automaticFailures, 1) }), enabled: admin });
  const latest = failures.data?.jobs[0];
  if (!admin || !latest || latest.id <= seen) return [];
  const total = failures.data!.total;
  const library = latest.media_library_id == null ? undefined : libraries.get(latest.media_library_id);
  return [
    {
      id: `automatic-failures-${latest.id}`,
      kind: "job",
      label: total === 1 ? "An automatic Job failed" : `${formatNumber(total)} automatic Jobs failed`,
      context: (
        <>
          {[`${total === 1 ? "" : "Latest: "}${jobName(latest)}`, library?.name].filter(Boolean).join(" · ")}
          {latest.finished_at && (
            <>
              {" "}
              · <Time value={latest.finished_at} display="relative" />
            </>
          )}
        </>
      ),
      state: "waiting",
      action: {
        label: "Open",
        icon: ListChecks,
        onSelect: () => {
          setSeen(latest.id);
          void navigate({ to: "/jobs", search: { tab: "failed", ...automaticFailures } });
        },
      },
    },
  ];
}
