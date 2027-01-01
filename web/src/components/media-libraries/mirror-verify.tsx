// "Verify now" on a Mirror's page (#1200): every Holding of it, at once. It
// is a bulk job like any other verify (#524), but nothing of it needs a look
// first, since it only reads: so it's planned and started in one go, and
// what it finds wrong is copied again from the source (#1174).

import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { Button, toast } from "kumimono";
import { FileCheck, ListTodo } from "lucide-react";

import { type BulkJob, createBulkJob, executeBulkJob, getBulkJob, listMediaLibraryHoldingIds } from "@/client";
import { getMediaLibraryQueryKey } from "@/client/@tanstack/react-query.gen";
import type { Mirror } from "@/components/media-libraries/mirrors";
import { isAdminOnly } from "@/lib/admin";
import { errorMessage } from "@/lib/format";

const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

/** Verify every Holding: plan it, wait for the plan, start it. It goes on if the page is left. */
async function verifyAll(library: number): Promise<BulkJob> {
  const { data: holdings } = await listMediaLibraryHoldingIds({ path: { id: library }, throwOnError: true });
  let { data: bulk } = await createBulkJob({
    path: { id: library },
    body: { action: "verify", holding_ids: holdings.ids },
    throwOnError: true,
  });
  while (bulk.state === "surveying") {
    await wait(500);
    ({ data: bulk } = await getBulkJob({ path: { id: bulk.id }, throwOnError: true }));
  }
  if (bulk.state !== "planned") return bulk;
  return (await executeBulkJob({ path: { id: bulk.id }, throwOnError: true })).data;
}

export function VerifyNow({ mirror }: { mirror: Mirror }) {
  const navigate = useNavigate();
  const cache = useQueryClient();
  // Every User sees that one is under way, whoever started it.
  const running = !!mirror.last_verify && !mirror.last_verify.ended_at;
  const verify = useMutation({
    mutationFn: () => verifyAll(mirror.id),
    onSuccess: (bulk) => {
      void cache.invalidateQueries({ queryKey: getMediaLibraryQueryKey({ path: { id: mirror.id } }) });
      toast.success(`Verifying ${mirror.name}`, {
        action: {
          label: "Open Bulk job",
          icon: ListTodo,
          onClick: () => void navigate({ to: "/jobs/bulk/$id", params: { id: bulk.id } }),
        },
      });
    },
    onError: (error) =>
      !isAdminOnly(error) && toast.danger(`Couldn't verify ${mirror.name}`, { description: errorMessage(error) }),
  });
  return (
    <Button
      icon={FileCheck}
      busy={verify.isPending}
      disabledReason={
        running && !verify.isPending
          ? "It's being verified now"
          : mirror.holding_count === 0
            ? "It has no Holdings to verify yet"
            : undefined
      }
      onClick={() => verify.mutate()}
    >
      Verify now
    </Button>
  );
}
