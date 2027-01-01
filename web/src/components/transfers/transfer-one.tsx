// Copying or moving one Holding to another library (#522; design: "A
// Holding · copy or move it, from its Release's Files tab"): the library to
// go to, then its dry run inline (a bulk job of one, as the API makes every
// copy and move), then executing it, which starts its Transfer. It follows
// in the status bar and on Jobs › Transfers. Closed before executing, the
// dry run is discarded. An Administrator's.

import { useMutation, useQuery } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { Button, Card, Dialog, Fact, Facts, Row, Spinner, Text, toast } from "kumimono";
import { ArrowLeftRight, Copy, FlaskConical, FolderInput } from "lucide-react";
import { useEffect, useState } from "react";

import type { BulkJob, Holding, MediaLibrary } from "@/client";
import { cancelBulkJob } from "@/client";
import {
  createBulkJobMutation,
  executeBulkJobMutation,
  getBulkJobOptions,
  listBulkJobItemsOptions,
} from "@/client/@tanstack/react-query.gen";
import { TransferChoices, useLast, useTransferChoice } from "@/components/bulk/start";
import { isAdminOnly } from "@/lib/admin";
import { errorMessage, formatNumber } from "@/lib/format";

function files(count: number): string {
  return `${formatNumber(count)} ${count === 1 ? "file" : "files"}`;
}

export function TransferHoldingDialog({
  holding,
  library,
  name,
  action,
  onClose,
}: {
  holding: Holding;
  library: MediaLibrary;
  /** What the Holding is called here: its Release's title. */
  name: string;
  action: "copy" | "move" | undefined;
  onClose: () => void;
}) {
  const navigate = useNavigate();
  const open = action != null;
  const move = useLast(action) === "move";
  const choice = useTransferChoice(library, open);
  const [bulk, setBulk] = useState<BulkJob>();
  useEffect(() => {
    if (!open) setBulk(undefined);
  }, [open]);
  const planned = useQuery({
    ...getBulkJobOptions({ path: { id: bulk?.id ?? 0 } }),
    enabled: bulk != null,
    // Live events say when its survey comes back; this is the fallback.
    refetchInterval: (query) => (query.state.data?.state === "surveying" ? 2000 : false),
  }).data;
  const job = planned ?? bulk;
  const item = useQuery({
    ...listBulkJobItemsOptions({ path: { id: bulk?.id ?? 0 }, query: { limit: 1 } }),
    enabled: job?.state === "planned",
  }).data?.items[0];
  const plan = item?.plan;
  const target = choice.picked;

  const create = useMutation({
    ...createBulkJobMutation(),
    onSuccess: setBulk,
    onError: (error) =>
      !isAdminOnly(error) && toast.danger(`Couldn't plan the ${move ? "move" : "copy"}`, { description: errorMessage(error) }),
  });
  const execute = useMutation({
    ...executeBulkJobMutation(),
    onSuccess: () => {
      const where = job?.target_media_library_id === target?.id ? target?.name : "the other library";
      toast.success(`${move ? "Moving" : "Copying"} ${name} to ${where}`, {
        description: "It follows in the status bar and on Jobs › Transfers.",
        action: { label: "Transfers", icon: ArrowLeftRight, onClick: () => void navigate({ to: "/jobs/transfers" }) },
      });
      setBulk(undefined);
      onClose();
    },
    onError: (error) => toast.danger("Couldn't start it", { description: errorMessage(error) }),
  });
  // Closing it before it's executed discards the dry run.
  const close = () => {
    if (bulk && (job?.state === "planned" || job?.state === "surveying")) void cancelBulkJob({ path: { id: bulk.id } });
    setBulk(undefined);
    onClose();
  };

  const skipped = item?.state === "skipped";
  const left = plan?.left_behind ?? [];
  const verb = move ? "Move" : "Copy";
  return (
    <Dialog
      open={open}
      onOpenChange={(next) => !next && close()}
      size="lg"
      title={`${verb} ${name} to another Media library`}
      description={
        move
          ? `Its files go where the other library's patterns name them, and the old ones go to ${library.name}'s trash. The Holding stays the same one.`
          : `A second Holding of the Release, named by the other library's patterns. ${library.name} keeps its files as they are.`
      }
      start={
        bulk
          ? "It follows in the status bar and on Jobs › Transfers."
          : `A dry run first: nothing ${move ? "moves" : "is copied"} until you say so.`
      }
      action={
        !bulk ? (
          <Button
            icon={FlaskConical}
            variant="primary"
            disabled={!target}
            busy={create.isPending}
            onClick={() =>
              target &&
              create.mutate({
                path: { id: library.id },
                body: {
                  action: move ? "move" : "copy",
                  holding_ids: [holding.id],
                  target_media_library_id: target.id,
                  left_behind: move ? choice.leftBehind : "leave",
                },
              })
            }
          >
            {`Plan the ${move ? "move" : "copy"}`}
          </Button>
        ) : (
          <Button
            icon={move ? FolderInput : Copy}
            variant="primary"
            disabled={job?.state !== "planned" || !plan || skipped}
            busy={execute.isPending}
            onClick={() => execute.mutate({ path: { id: bulk.id } })}
          >
            {`${verb} ${plan ? files(plan.move_count) : "it"}`}
          </Button>
        )
      }
    >
      {!bulk ? (
        <TransferChoices choice={choice} move={move} />
      ) : (
        <Card title="The dry run" level={3}>
          {job?.state === "surveying" || !item ? (
            <Row>
              <Spinner />
              <Text muted>Looking at its folder: nothing changes on the disk yet.</Text>
            </Row>
          ) : skipped ? (
            <Text muted>{item.reason ?? "There's nothing to do."}</Text>
          ) : plan ? (
            <>
              <Facts>
                <Fact label={library.name} mono>
                  {plan.old_folder}
                </Fact>
                <Fact label={target?.name ?? "The other Media library"} mono>
                  {plan.new_folder}
                </Fact>
              </Facts>
              <Text size="small" muted>
                {`${files(plan.move_count)}, named by ${target?.name ?? "the other library"}'s patterns.`}
                {move &&
                  left.length > 0 &&
                  ` ${files(left.length)} in its folder ${left.length === 1 ? "isn't" : "aren't"} the Holding's: ${
                    { leave: "left where they are", bring: "brought along", trash: "put in the trash" }[choice.leftBehind]
                  }.`}
              </Text>
            </>
          ) : null}
        </Card>
      )}
    </Dialog>
  );
}
