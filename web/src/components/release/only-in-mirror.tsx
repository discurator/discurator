// On a Release's Files tab (#1202, #1178), when a library lost its files and
// only a Mirror still has them: which one, until when, and the way to have
// them back. Every User sees where they are; an Administrator restores them.

import { useQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { Button, Notice } from "kumimono";
import { ArchiveRestore, ArrowLeftRight, History } from "lucide-react";

import type { Release, Restorable } from "@/client";
import { listReleaseRestorableOptions } from "@/client/@tanstack/react-query.gen";
import { useMediaLibraries } from "@/components/jobs/hooks";
import { useStartRestore, whyNot } from "@/components/media-libraries/restores";
import { nameList, useIsAdmin } from "@/lib/admin";
import { shortDay } from "@/lib/format";

/** What only Mirrors still have of a Release. */
export function useOnlyInMirrors(release: Release): Restorable[] {
  return useQuery(listReleaseRestorableOptions({ path: { id: release.id } })).data ?? [];
}

/**
 * Which of the Mirrors that have the same Holding to restore it from: the one
 * that is at it already, else one that can, and that has it the longest.
 */
function best(items: Restorable[]): Restorable {
  const started = items.find((item) => item.transfer_id != null);
  if (started) return started;
  const until = (item: Restorable) => (item.kind === "removed" && item.kept_until ? item.kept_until : "9999");
  return [...items].sort(
    (a, b) => Number(!!whyNot(a)) - Number(!!whyNot(b)) || until(b).localeCompare(until(a)) || a.media_library_id - b.media_library_id,
  )[0];
}

export function OnlyInMirrors({ items }: { items: Restorable[] }) {
  // A library's Holding, whichever of its Mirrors have it.
  const lost = new Map<string, Restorable[]>();
  for (const item of items) {
    const key = `${item.source_media_library_id} ${item.folder}`;
    lost.set(key, [...(lost.get(key) ?? []), item]);
  }
  return [...lost].map(([key, all]) => <OnlyInMirror key={key} items={all} />);
}

function OnlyInMirror({ items }: { items: Restorable[] }) {
  const admin = useIsAdmin();
  const libraries = useMediaLibraries();
  const { start, pending } = useStartRestore();
  const item = best(items);
  const nameOf = (id: number, otherwise: string) => libraries.get(id)?.name ?? otherwise;
  const mirror = nameOf(item.media_library_id, "A Mirror");
  const source = nameOf(item.source_media_library_id, "its Media library");
  const others = [...new Set(items.map((other) => other.media_library_id))]
    .filter((id) => id !== item.media_library_id)
    .map((id) => nameOf(id, "another Mirror"));
  const restoring = item.transfer_id != null && item.transfer_state !== "failed" && item.transfer_state !== "cancelled";
  const why = whyNot(item);
  const where =
    item.kind === "removed"
      ? item.kept_until
        ? `They're in that Mirror's trash until ${shortDay(item.kept_until, { long: true })}.`
        : "They're in that Mirror's trash."
      : item.kind === "waiting"
        ? `The Mirror is paused until an Administrator says whether to keep them. If ${source}'s disk isn't mounted, mount it and scan it instead.`
        : "The Mirror keeps them.";
  const undo = item.undo_change_set_id;
  return (
    <Notice
      icon={ArchiveRestore}
      title={`${mirror} still has ${item.number > 1 ? `the files of Holding ${item.number}` : "this Release's files"}`}
      actions={
        admin &&
        (undo != null ? (
          <Button icon={History} link={<Link to="/recent-changes" search={{ set: undo }} />}>
            Open Change
          </Button>
        ) : item.transfer_state === "failed" ? (
          <Button icon={ArrowLeftRight} link={<Link to="/jobs/transfers" search={{ view: "failed" }} />}>
            Open Transfers
          </Button>
        ) : !why ? (
          <Button
            icon={ArchiveRestore}
            busy={pending}
            onClick={() =>
              void start(item.media_library_id, [
                item.removed_holding_id != null ? { removed_holding_id: item.removed_holding_id } : { holding_id: item.holding_id },
              ]).catch(() => undefined)
            }
          >
            {`Restore to ${source}…`}
          </Button>
        ) : undefined)
      }
    >
      {`${source} lost them${item.since ? ` on ${shortDay(item.since, { long: true })}` : ""}. `}
      {restoring ? "They're being restored now." : where}
      {!restoring && others.length > 0 && ` ${nameList(others)} ${others.length === 1 ? "has" : "have"} them too.`}
      {!restoring && why && ` ${why}.`}
      {!restoring && !why && !admin && " An Administrator can restore them."}
    </Notice>
  );
}
