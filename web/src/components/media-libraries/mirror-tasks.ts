// The status bar's word on what a Mirror needs an Administrator for (#1201,
// #1172; design: "The status bar"): it paused before a large removal, it has
// been behind for more than 7 days, or files of it keep failing. A task each,
// for as long as the server has the problem, with one action that opens the
// Mirror. Other Users see it on the Mirror's page alone.

import { useNavigate } from "@tanstack/react-router";
import { FolderTree } from "lucide-react";

import type { Problem } from "@/client";
import { useMediaLibraries } from "@/components/jobs/hooks";
import { count, isMirror, type Mirror, wouldGo } from "@/components/media-libraries/mirrors";
import type { StatusTask } from "@/components/status-bar/tasks";
import { useIsAdmin } from "@/lib/admin";
import { bytes, daysSince, shortDay } from "@/lib/format";

export function useMirrorTasks(): StatusTask[] {
  const admin = useIsAdmin();
  const libraries = useMediaLibraries();
  const navigate = useNavigate();
  if (!admin) return [];
  return [...libraries.values()].filter(isMirror).flatMap((mirror) =>
    mirror.follows.problems.map(
      (problem): StatusTask => ({
        id: `mirror-${mirror.id}-${problem.kind}`,
        kind: "job",
        ...words(mirror, problem),
        state: "waiting",
        action: {
          ...(problem.kind === "large_removal" ? { label: "Review", icon: "show" } : { label: "Open", icon: FolderTree }),
          onSelect: () => void navigate({ to: "/media-libraries/$id", params: { id: mirror.id } }),
        },
      }),
    ),
  );
}

function words({ name, holding_count, follows }: Mirror, problem: Problem): Pick<StatusTask, "label" | "context"> {
  switch (problem.kind) {
    case "large_removal":
      return {
        label: `${name} is paused`,
        context: sentence(`${wouldGo(follows.removals?.holdings ?? 0, holding_count)} would be removed`),
      };
    case "behind":
      return {
        label: `${name} is ${count(daysSince(problem.since), "day")} behind`,
        context: [
          follows.in_step_at ? `Last in step ${shortDay(follows.in_step_at, { long: true })}` : "Not in step yet",
          follows.behind.bytes > 0 && `${bytes(follows.behind.bytes)} to go`,
        ]
          .filter(Boolean)
          .join(" · "),
      };
    case "failing_files":
      return {
        label: `${count(problem.files, "file")} ${problem.files === 1 ? "keeps" : "keep"} failing in ${name}`,
        context: problem.failing[0] && sentence(shorter(problem.failing[0].message)),
      };
  }
}

const sentence = (words: string) => words.charAt(0).toUpperCase() + words.slice(1);

/** "couldn't write: disk full": why, without the long path that would push it out of the row. */
const shorter = (message: string) => message.replace(/^(couldn't [a-z ]+?) \/.*: /, "$1: ");
