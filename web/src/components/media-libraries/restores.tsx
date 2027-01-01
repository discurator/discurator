// What a restore from a Mirror (#1202, #1178) is made of, for each place one
// starts from: the Mirror's Restore tab, a Release's Files tab, and a restore
// that's planned again.

import { useMutation } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { StatusCell, TextCell, toast } from "kumimono";

import type { Restorable, RestoreItem } from "@/client";
import { createRestoreMutation } from "@/client/@tanstack/react-query.gen";
import { isAdminOnly } from "@/lib/admin";
import { daysSince, errorMessage, sentence, shortDay } from "@/lib/format";

/** Plan restoring `items` from a Mirror, and open the dry run: nothing changes before that's confirmed. */
export function useStartRestore() {
  const navigate = useNavigate();
  const create = useMutation({
    ...createRestoreMutation(),
    onSuccess: (job) => void navigate({ to: "/jobs/bulk/$id", params: { id: job.id } }),
    onError: (error) => {
      if (!isAdminOnly(error)) toast.danger("Couldn't plan the restore", { description: errorMessage(error) });
    },
  });
  return {
    /** The mutation says what went wrong; this only rejects. */
    start: (mirror: number, items: RestoreItem[]) => create.mutateAsync({ path: { id: mirror }, body: { items } }),
    pending: create.isPending,
  };
}

/** Why it can't be restored now, in the page's words. */
export function whyNot(item: Restorable): string | undefined {
  if (item.undo_change_set_id != null) return "Its Release was deleted: undo that first";
  if (item.transfer_id != null) {
    if (item.transfer_state === "failed") return "Its restore failed: retry or stop that first";
    if (item.transfer_state === "cancelled") return "What a stopped restore put back is being removed";
    return "It's being restored now";
  }
  return item.why_not ? sentence(item.why_not) : undefined;
}

/** From how many days left on the trash's end is a warning. */
const SOON_DAYS = 7;

/** Until when it's in the Mirror's trash: "Until 26 Jan", then "4 days left", "Tomorrow". */
export function InTrash({ until }: { until: string | null | undefined }) {
  if (!until) return <TextCell>Until it's emptied</TextCell>;
  const left = -daysSince(until);
  if (left > SOON_DAYS) return <TextCell>{`Until ${shortDay(until)}`}</TextCell>;
  return <StatusCell tone="warning">{left > 1 ? `${left} days left` : left === 1 ? "Tomorrow" : "Today"}</StatusCell>;
}
