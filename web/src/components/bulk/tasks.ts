// The status bar's bulk jobs (#524): one task each while it hasn't ended.
// Planning and running; a dry run waits for the Administrator to review it.
// From the bulk job list, which `bulk_job_changed` keeps current.

import { useQuery } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { ListTodo } from "lucide-react";

import { listBulkJobsOptions } from "@/client/@tanstack/react-query.gen";
import { progressOf } from "@/components/bulk/parts";
import { bulkRunning, bulkTitle, executed, n } from "@/components/bulk/text";
import { useMediaLibraries } from "@/components/jobs/hooks";
import { states } from "@/components/jobs/states";
import type { StatusTask } from "@/components/status-bar/tasks";
import { useIsAdmin } from "@/lib/admin";

export function useBulkTasks(): StatusTask[] {
  const admin = useIsAdmin();
  const { data } = useQuery({ ...listBulkJobsOptions({ query: { active: true, limit: 20 } }), enabled: admin });
  const libraries = useMediaLibraries();
  const navigate = useNavigate();
  if (!admin) return [];
  return (data?.bulk_jobs ?? []).map((job) => {
    const library = libraries.get(job.media_library_id)?.name;
    const open = () => void navigate({ to: "/jobs/bulk/$id", params: { id: job.id } });
    if (job.state === "planned") {
      return {
        id: `bulk-${job.id}`,
        kind: "job",
        label: `${bulkTitle(job, libraries)}: ${states.dryRun.word.toLowerCase()}`,
        context: library,
        state: "waiting",
        action: { label: "Review", icon: "show", onSelect: open },
      };
    }
    const { ended, of } = executed(job);
    const where =
      job.state === "surveying"
        ? `planning · ${n(job.counts.planned + job.counts.skipped)} of ${n(job.counts.holdings)}`
        : `${n(ended)} of ${n(of)}`;
    return {
      id: `bulk-${job.id}`,
      kind: "job",
      label: `${bulkRunning(job, libraries)}${library ? ` in ${library}` : ""}`,
      context: where,
      state: "running",
      progress: progressOf(job),
      action: { label: "Open", icon: ListTodo, onSelect: open },
    };
  });
}
