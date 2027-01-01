// The status bar's notifications of what libraries' schedules found (#740):
// for an Administrator, a task per library whose scheduled Scan left Found
// albums waiting in Scan review (until they are reviewed), and one per
// scheduled verify that found damaged or missing files or failed jobs (until it
// is opened, which this browser remembers). From the library list, which the
// server's `scheduled_scan_found_albums` and `scheduled_verify_found_problems`
// events refresh.

import { useNavigate } from "@tanstack/react-router";
import { ListTodo } from "lucide-react";

import { useMediaLibraries } from "@/components/jobs/hooks";
import type { StatusTask } from "@/components/status-bar/tasks";
import { useIsAdmin } from "@/lib/admin";
import { formatNumber } from "@/lib/format";
import { useStored } from "@/lib/stored";

const seenKey = "discurator.scheduled-verifies-seen";

function isIds(value: unknown): value is number[] {
  return Array.isArray(value) && value.every((v) => typeof v === "number");
}

function count(n: number, one: string, many = `${one}s`): string {
  return `${formatNumber(n)} ${n === 1 ? one : many}`;
}

export function useScheduleTasks(): StatusTask[] {
  const admin = useIsAdmin();
  const libraries = useMediaLibraries();
  const navigate = useNavigate();
  const [seen, setSeen] = useStored<number[]>(seenKey, [], isIds);
  if (!admin) return [];
  const tasks: StatusTask[] = [];
  for (const library of libraries.values()) {
    const scan = library.scheduled_scan;
    if (scan && scan.state === "succeeded" && (scan.found_albums ?? 0) > 0 && scan.waiting > 0) {
      tasks.push({
        id: `scheduled-scan-${scan.scan_id}`,
        kind: "scan",
        label: `Scheduled Scan of ${library.name}: ${count(scan.found_albums ?? 0, "Found album")}`,
        context: `${count(scan.waiting, "Found album")} waiting for review`,
        state: "waiting",
        action: {
          label: "Review",
          icon: "show",
          onSelect: () =>
            void navigate({ to: "/media-libraries/$id/scan", params: { id: library.id } }),
        },
      });
    }
    const verify = library.scheduled_verify;
    // A Mirror repairs what it can first (`repairing`), and says what is left.
    const problems = verify ? verify.damaged + verify.missing + verify.unrepaired + verify.failed : 0;
    if (verify?.ended && !verify.repairing && problems > 0 && !seen.includes(verify.bulk_job_id)) {
      const found = [
        verify.damaged > 0 && `${count(verify.damaged, "Holding")} damaged`,
        verify.missing > 0 && `${count(verify.missing, "Holding")} with files missing`,
        verify.unrepaired > 0 && `${count(verify.unrepaired, "file")} not repaired`,
        verify.failed > 0 && `${count(verify.failed, "Job")} failed`,
      ].filter(Boolean);
      tasks.push({
        id: `scheduled-verify-${verify.bulk_job_id}`,
        kind: "job",
        label: `Scheduled verify of ${library.name} found problems`,
        context: found.join(" · "),
        state: "waiting",
        action: {
          label: "Open",
          icon: ListTodo,
          onSelect: () => {
            // Opened: told. Only the last few are kept.
            setSeen([verify.bulk_job_id, ...seen].slice(0, 50));
            void navigate({ to: "/jobs/bulk/$id", params: { id: verify.bulk_job_id } });
          },
        },
      });
    }
  }
  return tasks;
}
