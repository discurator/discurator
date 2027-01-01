// The status bar's word on the dry run before a Media library becomes a
// Mirror (#1200, #1176): for an Administrator, a task while one waits to be
// looked at, or couldn't read its folder. Reading is a Job, which `useJobTasks`
// has.

import { useNavigate } from "@tanstack/react-router";

import { useMediaLibraries } from "@/components/jobs/hooks";
import type { StatusTask } from "@/components/status-bar/tasks";
import { useIsAdmin } from "@/lib/admin";

export function useDryRunTasks(): StatusTask[] {
  const admin = useIsAdmin();
  const libraries = useMediaLibraries();
  const navigate = useNavigate();
  if (!admin) return [];
  return [...libraries.values()].flatMap((library): StatusTask[] => {
    const state = library.follow_dry_run;
    if (state !== "waiting" && state !== "failed") return [];
    return [
      {
        id: `follow-dry-run-${library.id}`,
        kind: "scan",
        label: state === "waiting" ? `Dry run of ${library.name} ready` : `Dry run of ${library.name} failed`,
        context: state === "waiting" ? "Nothing changes until you start it" : "Its folder couldn't be read",
        state: "waiting",
        action: {
          label: "Review",
          icon: "show",
          onSelect: () => void navigate({ to: "/settings/media-libraries/$id", params: { id: String(library.id) } }),
        },
      },
    ];
  });
}
