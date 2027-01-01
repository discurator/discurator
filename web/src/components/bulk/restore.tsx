// A restore from a Mirror (#1202, #1178; design: "The restore's dry run,
// progress and result"), where its Bulk job's page says something else than
// the others': how much is copied and where to, what can't be restored and
// what to do about it, and how it went. Its items are Holdings its source
// lost, each made again there, or Holdings whose damaged files are replaced.

import { useMutation, useQueries, useQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import {
  Button,
  Card,
  Change,
  Grid,
  type ListColumn,
  Notice,
  Stack,
  Stat,
  Stats,
  StatusCell,
  Subheading,
  Text,
  TextCell,
  toast,
  ToneText,
} from "kumimono";
import { ArrowLeftRight, CircleCheck, History } from "lucide-react";
import type { ReactNode } from "react";

import { type BulkItem, type BulkJob, cancelBulkJob, getBulkJobItem, type RestoreItem, retryTransfer } from "@/client";
import {
  getBulkJobItemOptions,
  getChangeSetOptions,
  getHoldingOptions,
  getTransferOptions,
  listBulkJobItemsOptions,
} from "@/client/@tanstack/react-query.gen";
import { bulkTitle, holdings, n } from "@/components/bulk/text";
import { useMediaLibraries } from "@/components/jobs/hooks";
import { StateCell, states } from "@/components/jobs/states";
import { aboutTime, count } from "@/components/media-libraries/mirrors";
import { useStartRestore } from "@/components/media-libraries/restores";
import { progressOf, TransferState } from "@/components/transfers/transfers";
import { isAdminOnly } from "@/lib/admin";
import { bytes, errorMessage, sentence, shortDay } from "@/lib/format";

/** The most of its items the page looks at to say what they are together. */
const LOOKED_AT = 500;

export type Restore = {
  items: BulkItem[];
  /** Whether `items` are all of them. */
  whole: boolean;
  /** Its items are Holdings the source still has, with files found damaged or missing. */
  repairs: boolean;
  /** The files it copies, when that's known. */
  files: number | undefined;
};

/** What a restore is of, beyond its counts; nothing for another Bulk job. */
export function useRestore(job: BulkJob): Restore | undefined {
  const enabled = job.action === "restore";
  const list = useQuery({
    ...listBulkJobItemsOptions({ path: { id: job.id }, query: { limit: LOOKED_AT } }),
    enabled,
  }).data;
  // One is made of picks from one list, so its first Holding tells for all.
  const first = list?.items.find((item) => item.holding_id != null)?.holding_id;
  const holding = useQuery({ ...getHoldingOptions({ path: { id: first ?? 0 } }), enabled: enabled && first != null }).data;
  if (!enabled) return undefined;
  const items = list?.items ?? [];
  const whole = !!list && list.total <= items.length;
  const planned = items.filter((item) => item.state !== "skipped");
  return {
    items,
    whole,
    repairs: holding != null && holding.media_library_id === job.target_media_library_id,
    files:
      whole && items.every((item) => item.state !== "surveying")
        ? planned.reduce((sum, item) => sum + (item.plan?.move_count ?? 0), 0)
        : undefined,
  };
}

/** "Restore 3 Holdings to Lossless", or "Restore 3 files to Lossless" where the Holdings are there still. */
export function restoreTitle(job: BulkJob, restore: Restore, libraries: ReturnType<typeof useMediaLibraries>): string {
  if (!restore.repairs) return bulkTitle(job, libraries);
  const to = libraries.get(job.target_media_library_id ?? 0)?.name ?? "its source";
  return `Restore ${restore.files ? count(restore.files, "file") : "files"} to ${to}`;
}

/** The button that starts it. */
export function restoreLabel(job: BulkJob, restore: Restore): string {
  return restore.repairs && restore.files !== undefined
    ? `Restore ${count(restore.files, "file")}`
    : `Restore ${holdings(job.counts.planned)}`;
}

/** Its folder there is taken by now, so it goes beside it. */
const besides = ({ plan }: BulkItem) => !!plan && plan.new_folder !== plan.old_folder;

/** What the dry run would do. */
export function RestoreCounts({ job, restore }: { job: BulkJob; restore: Restore }) {
  const libraries = useMediaLibraries();
  const to = libraries.get(job.target_media_library_id ?? 0)?.name ?? "its source";
  const c = job.counts;
  const size = c.bytes ?? 0;
  const beside = restore.items.filter(besides).length;
  const replaced = restore.items.reduce((sum, { plan }) => sum + (plan?.replaced?.length ?? 0), 0);
  return (
    <Card>
      <Stats>
        {!restore.repairs && <Stat value={n(c.planned)} label={`${c.planned === 1 ? "Holding" : "Holdings"} to restore`} />}
        <Stat value={n(c.moves)} label={`${c.moves === 1 ? "file" : "files"} to copy${size > 0 ? `, ${bytes(size)}` : ""}`} />
        {restore.repairs && restore.whole && (
          <Stat value={n(replaced)} label={`damaged ${replaced === 1 ? "file" : "files"} to ${to}'s trash`} />
        )}
        {!restore.repairs && restore.whole && <Stat value={n(beside)} label="to a new folder" />}
        {c.skipped > 0 && <Stat value={<ToneText tone="warning">{n(c.skipped)}</ToneText>} label="can't be restored" />}
        {job.state === "surveying" && <Stat value={n(c.surveying)} label="still being planned" />}
      </Stats>
    </Card>
  );
}

/** What to know before it starts. */
export function RestoreFacts({ job, restore }: { job: BulkJob; restore: Restore }) {
  const mirror = useMediaLibraries().get(job.media_library_id);
  // Limits of one on its source's own Agent aren't used.
  const follows = mirror?.follows?.same_agent ? undefined : mirror?.follows;
  const speed = follows?.max_mbit_per_second;
  const hours = follows?.copying_hours;
  const parts = [
    speed != null && !!job.counts.bytes && `Copying takes ${aboutTime((job.counts.bytes * 8) / (speed * 1_000_000)).replace(/^A/, "a").replace(/^L/, "l")}.`,
    speed != null && `A restore keeps to the Mirror's highest speed${hours ? ", but doesn't wait for its hours" : ""}.`,
    speed == null && hours && "A restore doesn't wait for the Mirror's hours.",
    restore.repairs
      ? "The Mirror's files are checked by hash on the way. A file someone edited since the verify is left as it is, unless you picked it by name."
      : "Each Holding gets its Tracks and Rips back.",
  ];
  return (
    <Text size="small" muted>
      {parts.filter(Boolean).join(" ")}
    </Text>
  );
}

/** Plan `items` of it again, by what they put back: a Holding its source has names its files. */
function useAgain(job: BulkJob, restore: Restore) {
  const { start } = useStartRestore();
  return useMutation({
    mutationFn: async (items: BulkItem[]) => {
      const wanted: RestoreItem[] = [];
      for (const item of items) {
        if (item.removed_holding_id != null) wanted.push({ removed_holding_id: item.removed_holding_id });
        else if (item.holding_id != null && !restore.repairs) wanted.push({ holding_id: item.holding_id });
        else if (item.holding_id != null) {
          // The list has only an item's first few files.
          const { data } = await getBulkJobItem({ path: { id: job.id, position: item.position }, throwOnError: true });
          wanted.push({ holding_id: item.holding_id, files: data.plan?.moves.map((move) => move.to) ?? [] });
        }
      }
      if (wanted.length === 0) {
        toast.danger("Couldn't plan it again", { description: "None of it is left in the Mirror." });
        return;
      }
      await start(job.media_library_id, wanted);
      // A dry run that is replaced is discarded.
      if (job.state === "planned") await cancelBulkJob({ path: { id: job.id } });
    },
  });
}

/** What of it can't be restored before a deletion is undone, one for each Change set. */
export function DeletedReleases({ job, restore }: { job: BulkJob; restore: Restore }) {
  const again = useAgain(job, restore);
  const refused = restore.items.filter((item) => item.undo_change_set_id != null);
  const sets = [...new Set(refused.map((item) => item.undo_change_set_id!))];
  const changes = useQueries({ queries: sets.map((id) => getChangeSetOptions({ path: { id } })) });
  if (job.state === "cancelled") return null;
  return sets.map((id, i) => {
    const mine = refused.filter((item) => item.undo_change_set_id === id);
    const set = changes[i]?.data;
    const deleted = set?.changes.filter((change) => change.object === "release" && change.action === "deleted") ?? [];
    const one = mine.length === 1;
    const name = one ? ((deleted.length === 1 && deleted[0].label) || mine[0].folder) : holdings(mine.length);
    const undone = !!set?.undone_by.length;
    return (
      <Notice
        key={id}
        tone="warning"
        title={`${name} can't be restored yet`}
        actions={
          <>
            <Button icon={History} link={<Link to="/recent-changes" search={{ set: id }} />}>
              Open Change
            </Button>
            {job.state === "planned" && (
              <Button icon="retry" disabled={!restore.whole} busy={again.isPending} onClick={() => again.mutate(restore.items)}>
                Plan it again
              </Button>
            )}
          </>
        }
      >
        {undone
          ? `The Change that deleted ${one ? "its Release" : "their Releases"} is undone. Plan the restore again to have ${one ? "it" : "them"} in it.`
          : `${one ? "Its Release was" : "Their Releases were"} deleted${set ? ` on ${shortDay(set.made_at, { long: true })}` : ""}. Undo that Change first, and the ${one ? "Release comes" : "Releases come"} back. Then plan the restore again.`}
      </Notice>
    );
  });
}

/** How it ended: what its source has again, or what wasn't restored and how to go on. */
export function RestoreResult({ job, restore }: { job: BulkJob; restore: Restore }) {
  const libraries = useMediaLibraries();
  const again = useAgain(job, restore);
  const mirror = libraries.get(job.media_library_id)?.name ?? "the Mirror";
  const target = libraries.get(job.target_media_library_id ?? 0);
  const to = target?.name ?? "its source";
  const failed = restore.items.filter((item) => item.transfer_state === "failed");
  // A stopped Transfer counts as failed, but there's nothing to retry: it's planned again.
  const stopped = restore.items.filter((item) => item.transfer_state === "cancelled");
  const refused = restore.items.filter((item) => item.state === "refused");
  const why = useQuery({
    ...getTransferOptions({ path: { id: failed[0]?.transfer_id ?? 0 } }),
    enabled: failed[0]?.transfer_id != null,
  }).data?.error;
  // A failed Transfer goes on where it stopped: a new restore would be refused while it's there.
  const retry = useMutation({
    mutationFn: async () => {
      for (const { transfer_id } of failed) {
        if (transfer_id != null) await retryTransfer({ path: { id: transfer_id }, throwOnError: true });
      }
    },
    onError: (error) => !isAdminOnly(error) && toast.danger("Couldn't retry it", { description: errorMessage(error) }),
  });
  if (job.state !== "finished") return null;
  const c = job.counts;
  const broken = Math.max(0, c.failed - stopped.length);
  if (c.failed + c.refused === 0) {
    if (c.succeeded === 0) return null;
    const one = c.succeeded === 1;
    const trashed = restore.items.some((item) => item.removed_holding_id != null);
    return (
      <Notice tone="success" icon={CircleCheck} title={restore.repairs ? `${to} has them intact again` : `${to} has ${one ? "it" : "them"} again`}>
        {restore.repairs
          ? restore.items.some((item) => item.plan?.replaced?.length)
            ? `What was damaged is in ${to}'s trash.`
            : "What was missing is back."
          : `With ${one ? "its" : "their"} Tracks and Rips.${trashed ? ` ${mirror} moves its own files back out of its trash.` : ""}`}
      </Notice>
    );
  }
  return (
    <>
      {stopped.length > 0 && (
        <Notice
          icon="stop"
          title={`${holdings(stopped.length)} ${stopped.length === 1 ? "wasn't restored: its Transfer was" : "weren't restored: their Transfers were"} stopped`}
          actions={
            <Button icon="retry" busy={again.isPending} onClick={() => again.mutate(stopped)}>
              {`Restore the ${n(stopped.length)} again…`}
            </Button>
          }
        >
          {`${stopped.length === 1 ? "Its" : "Their"} files are still in ${mirror}. Restoring ${stopped.length === 1 ? "it" : "them"} again starts with a dry run of its own.`}
        </Notice>
      )}
      {broken > 0 && (
        <Notice
          tone="warning"
          title={`${holdings(broken)} ${broken === 1 ? "wasn't restored: its Transfer" : "weren't restored: their Transfers"} failed`}
          actions={
            <>
              <Button icon="retry" busy={retry.isPending} disabled={failed.length === 0} onClick={() => retry.mutate()}>
                Retry
              </Button>
              <Button icon={ArrowLeftRight} link={<Link to="/jobs/transfers" search={{ view: "failed" }} />}>
                Open Transfers
              </Button>
            </>
          }
        >
          {/* Paths there without the library's root, which they all share. */}
          {why && `${sentence(why.replaceAll(`${target?.root_path ?? ""}/`, target ? "" : "/")).replace(/\.$/, "")}. `}
          {`${broken === 1 ? "Its" : "Their"} files are still safe in ${mirror}.`}
        </Notice>
      )}
      {c.refused > 0 && (
        <Notice
          tone="warning"
          title={`${holdings(c.refused)} ${c.refused === 1 ? "wasn't restored: it" : "weren't restored: they"} changed since the dry run`}
          actions={
            <Button icon="retry" busy={again.isPending} disabled={refused.length === 0} onClick={() => again.mutate(refused)}>
              {`Restore the ${n(c.refused)} again…`}
            </Button>
          }
        >
          The reason is on {c.refused === 1 ? "its row" : "each row"}. Restoring {c.refused === 1 ? "it" : "them"} again starts with a dry
          run of its own.
        </Notice>
      )}
    </>
  );
}

/** What becomes of an item, in the dry run and after. */
function outcome(item: BulkItem, repairs: boolean): string | undefined {
  const { plan } = item;
  if (!plan) return undefined;
  if (!repairs) return besides(item) ? `Its old folder, ${plan.old_folder}, is taken, so beside it` : "To its old folder";
  const replaced = plan.replaced?.length ?? 0;
  const missing = plan.move_count - replaced;
  return [
    replaced > 0 && `${n(replaced)} ${replaced === 1 ? "replaces a damaged file" : "replace damaged files"}`,
    missing > 0 && `${n(missing)} ${missing === 1 ? "was" : "were"} missing`,
  ]
    .filter(Boolean)
    .join(", ");
}

/** The columns of its items before their state. */
export function restoreColumns(restore: Restore, to: string): ListColumn<BulkItem>[] {
  return [
    {
      id: "folder",
      header: `Folder in ${to}`,
      width: "main",
      phone: "title",
      cell: (item) => {
        const refused = item.state === "skipped" || item.state === "refused";
        return (
          <TextCell
            mono
            detail={
              refused && item.reason ? (
                <ToneText tone="warning">
                  {item.undo_change_set_id != null ? "Its Release was deleted" : sentence(item.reason)}
                </ToneText>
              ) : (
                outcome(item, restore.repairs)
              )
            }
          >
            {item.plan?.new_folder ?? item.folder}
          </TextCell>
        );
      },
    },
    {
      id: "files",
      header: "Files",
      width: "fit",
      phone: "meta",
      cell: ({ plan }) =>
        plan ? (
          <TextCell>
            {[
              plan.move_count > 0 && `${count(plan.move_count, "file")}${plan.bytes ? `, ${bytes(plan.bytes)}` : ""}`,
              plan.skipped.length > 0 && `${n(plan.skipped.length)} left out`,
            ]
              .filter(Boolean)
              .join(" · ")}
          </TextCell>
        ) : (
          <TextCell>–</TextCell>
        ),
    },
  ];
}

/** An item being copied: how far, or what it waits for. */
export function CopyingState({ id }: { id: number }) {
  const transfer = useQuery(getTransferOptions({ path: { id } })).data;
  // A long reason would push the folder out of a phone's row: the notice over the list has it.
  if (transfer?.waiting_on) return <TransferState transfer={transfer} />;
  const done = transfer && progressOf(transfer);
  if (!done) return <StateCell state={states.copying} />;
  return <StatusCell tone="info" running>{`Copying, ${Math.floor(done * 100)}%`}</StatusCell>;
}

/** What an item's row opens to: each file it puts back, and those it doesn't. */
export function RestoreDetail({ job, item, repairs }: { job: BulkJob; item: BulkItem; repairs: boolean }) {
  const detail = useQuery(getBulkJobItemOptions({ path: { id: job.id, position: item.position } }));
  const full = detail.data ?? item;
  const { plan } = full;
  if (!plan) {
    return (
      <Text size="small" muted>
        {full.reason ? sentence(full.reason) : full.state === "surveying" ? "It's being planned." : "No plan."}
      </Text>
    );
  }
  const replaced = new Set(plan.replaced);
  const inside = (path: string) => (path.startsWith(`${plan.new_folder}/`) ? path.slice(plan.new_folder.length + 1) : path);
  const was = (path: string) => (path.startsWith(`${plan.old_folder}/`) ? path.slice(plan.old_folder.length + 1) : path);
  return (
    <Stack>
      {besides(full) && (
        <Text>
          <Change mono from={plan.old_folder} to={plan.new_folder} />
        </Text>
      )}
      <Grid>
        <Files title={`${count(plan.move_count, "file")} copied`}>
          {plan.moves.map((move) => (
            <Stack key={move.to} gap="title">
              <Text mono>{inside(move.to)}</Text>
              {repairs && (
                <Text size="small" muted>
                  {replaced.has(move.to) ? "Replaces the damaged file, which goes to the trash" : "Was missing, so it's put back"}
                </Text>
              )}
            </Stack>
          ))}
          {plan.move_count > plan.moves.length && (
            <Text size="small" muted>
              and {n(plan.move_count - plan.moves.length)} more…
            </Text>
          )}
        </Files>
        <Files title="Left out">
          {plan.skipped.length === 0 ? (
            <Text size="small" muted>
              None.
            </Text>
          ) : (
            plan.skipped.map((file) => (
              <Stack key={file.path} gap="title">
                <Text mono>{was(file.path)}</Text>
                <Text size="small" muted>
                  {sentence(file.why)}
                </Text>
              </Stack>
            ))
          )}
        </Files>
      </Grid>
    </Stack>
  );
}

function Files({ title, children }: { title: string; children: ReactNode }) {
  return (
    <Stack gap="title">
      <Subheading>{title}</Subheading>
      {children}
    </Stack>
  );
}
