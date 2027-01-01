// "Delete N Copies", Releases or Artists, in the picks bar of their lists
// (#1304): the rows picked by hand, up to 1,000, in one request. Opening the
// question asks the server first (`dry_run`), so it says which of them can't
// be deleted, and why, before the button is pressed. What is deleted is one
// Change set, which one Undo in the History brings back.

import { keepPreviousData, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Button, CheckboxField, Confirm, Dialog, Notice, RetryButton, TextList, toast } from "kumimono";
import { Trash2 } from "lucide-react";
import { type ReactNode, useState } from "react";

import {
  type Copy,
  type CopyKeptReason,
  deleteArtists,
  deleteCopies,
  deleteReleases,
  type ReleaseKeptReason,
} from "@/client";
import { useCollections } from "@/lib/catalogue";
import { errorMessage, formatNumber } from "@/lib/format";
import { on, type QueryId } from "@/live/invalidations";

/** The most that one request deletes. */
const most = 1000;
/** The names a reason lists before "and 3 more". */
const mostNames = 5;

type Kept = { name: string; reason: string };
type Answer = { deleted: number[]; kept: Kept[] };

/** Each reason as what those kept have in common, before their names. */
const copyReasons: Record<CopyKeptReason, string> = {
  has_rips: "With Rips, which are kept as history",
  being_pushed: "Being pushed to Discogs right now, so try again in a moment",
  not_linked: "In a Collection that isn't linked to Discogs any more",
  no_access: "In a Collection you can't change",
};
const releaseReasons: Record<ReleaseKeptReason, string> = {
  has_copies: "With Copies, which have to be deleted first",
  has_files: "With files in a Media library",
};
const credited = "Credited on a Release or a Track";

function names(all: string[]): string {
  const shown = all.slice(0, mostNames).join(", ");
  return all.length > mostNames ? `${shown} and ${formatNumber(all.length - mostNames)} more` : shown;
}

/** "With Copies, which have to be deleted first: Real, Etherwind", a line for each reason. */
function reasonLines(kept: Kept[]): string[] {
  const byReason = new Map<string, string[]>();
  for (const { reason, name } of kept) byReason.set(reason, [...(byReason.get(reason) ?? []), name]);
  return [...byReason].map(([reason, of]) => `${reason}: ${names(of)}`);
}

type Several = {
  /** "Copy", "Copies". */
  one: string;
  many: string;
  ids: number[];
  /** Every row that matches is picked, which deleting doesn't take. */
  allMatch?: boolean;
  /** What goes with `count` of them, and what the History can't bring back. */
  consequences: (count: number) => string;
  /** Deletes `ids`, or with `dryRun` says what that would do. */
  request: (ids: number[], dryRun: boolean) => Promise<Answer>;
  /** What `request` depends on besides the ids: another value asks again. */
  variant?: string;
  /** The lists and counts to fetch again at once. */
  stale: QueryId[];
  /** A choice that goes with it, for those of `ids` that would be deleted. */
  choice?: (going: number[]) => ReactNode;
  onOpen?: () => void;
  onDeleted: () => void;
};

function DeleteSeveral(props: Several) {
  const { one, many, ids, allMatch, onOpen } = props;
  const [open, setOpen] = useState(false);
  const why = allMatch
    ? `Only ${many} you tick can be deleted, not all that match`
    : ids.length > most
      ? `At most ${formatNumber(most)} ${many} can be deleted at a time`
      : undefined;
  return (
    <>
      <Button
        variant="danger-subtle"
        icon={Trash2}
        disabledReason={why}
        onClick={() => {
          onOpen?.();
          setOpen(true);
        }}
      >
        {allMatch ? `Delete ${many}` : `Delete ${counted(ids.length, one, many)}`}
      </Button>
      {open && <Question {...props} onClose={() => setOpen(false)} />}
    </>
  );
}

function counted(count: number, one: string, many: string): string {
  return `${formatNumber(count)} ${count === 1 ? one : many}`;
}

function Question({
  one,
  many,
  ids,
  consequences,
  request,
  variant,
  stale,
  choice,
  onDeleted,
  onClose,
}: Several & { onClose: () => void }) {
  const queryClient = useQueryClient();
  const preview = useQuery({
    queryKey: ["delete-several", many, ids, variant],
    queryFn: () => request(ids, true),
    // What can be deleted changes: asked afresh each time.
    staleTime: 0,
    gcTime: 0,
    placeholderData: keepPreviousData,
  });
  const remove = useMutation({
    // Only those the question named: one that could be deleted since stays.
    mutationFn: (going: number[]) => request(going, false),
    onSuccess: ({ deleted, kept }) => {
      onClose();
      onDeleted();
      if (deleted.length > 0) toast.success(`Deleted ${counted(deleted.length, one, many)}`);
      // Something changed between the question and its answer.
      if (kept.length > 0) {
        toast.warning(`${counted(kept.length, one, many)} kept`, { description: reasonLines(kept).join(". ") });
      }
    },
    onSettled: () => {
      for (const id of stale) void queryClient.invalidateQueries({ queryKey: on(id) });
    },
  });

  const { deleted, kept } = preview.data ?? { deleted: ids, kept: [] };
  const keptNotice = kept.length > 0 && (
    <Notice
      tone="warning"
      title={
        deleted.length > 0
          ? `${formatNumber(kept.length)} of the ${counted(ids.length, one, many)} can't be deleted and ${kept.length === 1 ? "stays" : "stay"} as ${kept.length === 1 ? "it is" : "they are"}`
          : undefined
      }
    >
      <TextList items={reasonLines(kept)} />
    </Notice>
  );

  if (preview.data && deleted.length === 0) {
    return (
      <Dialog
        open
        onOpenChange={(open) => !open && onClose()}
        size="sm"
        title={kept.length === 0 ? "Already deleted" : kept.length === 1 ? `This ${one} can't be deleted` : `These ${counted(kept.length, one, many)} can't be deleted`}
        cancel="Close"
      >
        {keptNotice || `Nothing is left of the ${counted(ids.length, one, many)} you picked.`}
        {choice?.(deleted)}
      </Dialog>
    );
  }
  const what = counted(deleted.length, one, many);
  return (
    <Confirm
      open
      onOpenChange={(open) => !open && !remove.isPending && onClose()}
      title={`Delete ${what}?`}
      description={consequences(deleted.length)}
      action={`Delete ${what}`}
      cancel="Cancel"
      danger
      // Busy while the server says what can be deleted, too.
      busy={remove.isPending || preview.isFetching}
      disabled={!preview.data || preview.isPlaceholderData}
      onConfirm={() => remove.mutate(deleted)}
      notice={
        remove.error ? (
          <Notice tone="danger" title={`The ${many} weren't deleted`}>
            {errorMessage(remove.error)}
          </Notice>
        ) : preview.error ? (
          <Notice
            tone="danger"
            title={`Couldn't check which ${many} can be deleted`}
            actions={<RetryButton onClick={() => void preview.refetch()} />}
          >
            {errorMessage(preview.error)}
          </Notice>
        ) : undefined
      }
    >
      {keptNotice}
      {choice?.(deleted)}
    </Confirm>
  );
}

export function DeleteCopies({ copies, onDeleted }: { copies: Copy[]; onDeleted: () => void }) {
  const collections = useCollections();
  const [fromDiscogs, setFromDiscogs] = useState(false);
  const items = copies
    .filter((copy) => copy.discogs_instance_id != null && collections.byId.get(copy.collection_id)?.discogs_username)
    .map((copy) => copy.id);
  const removing = items.length > 0 && fromDiscogs;
  const choice = (going: number[]) => {
    const count = items.filter((id) => going.includes(id)).length;
    // Ticked, it stays to be unticked: ticking can be what keeps the last of them.
    if (count === 0 && !removing) return null;
    return (
      <CheckboxField
        label={`Also remove ${going.length === 1 ? "it" : "them"} from the Discogs collection`}
        description={
          count === 0
            ? "None of the Copies that can be deleted is an item there."
            : `${counted(count, "Copy is an item", "Copies are items")} there. Otherwise ${count === 1 ? "it stays" : "they stay"}. The History can't undo removing ${count === 1 ? "it" : "them"} there.`
        }
        checked={fromDiscogs}
        onCheckedChange={setFromDiscogs}
      />
    );
  };
  const photos = copies.some((copy) => copy.photo_count > 0);
  return (
    <DeleteSeveral
      one="Copy"
      many="Copies"
      ids={copies.map((copy) => copy.id)}
      consequences={(count) =>
        `${count === 1 ? "Its Discs and their Conditions go with it. The Release stays." : "Their Discs and Conditions go with them. The Releases stay."}${
          photos ? " The History can bring the Copies back, but not their Photos' pictures." : ""
        }`
      }
      request={async (ids, dryRun) => {
        const { data } = await deleteCopies({
          body: { copy_ids: ids, dry_run: dryRun, remove_from_discogs: removing },
          throwOnError: true,
        });
        return {
          deleted: data.deleted,
          kept: data.kept.map((copy) => ({ name: copy.release.title.display.value, reason: copyReasons[copy.reason] })),
        };
      }}
      variant={fromDiscogs ? "discogs" : undefined}
      stale={["listCopies", "copySummary"]}
      onOpen={() => setFromDiscogs(false)}
      onDeleted={onDeleted}
      choice={choice}
    />
  );
}

type Picks = { ids: number[]; allMatch?: boolean; onDeleted: () => void };

export function DeleteReleases(picks: Picks) {
  return (
    <DeleteSeveral
      {...picks}
      one="Release"
      many="Releases"
      consequences={(count) =>
        count === 1
          ? "Its Media, Tracks, images and Snapshots go with it. The History can bring it back, but not its images and Snapshots."
          : "Their Media, Tracks, images and Snapshots go with them. The History can bring them back, but not their images and Snapshots."
      }
      request={async (ids, dryRun) => {
        const { data } = await deleteReleases({ body: { release_ids: ids, dry_run: dryRun }, throwOnError: true });
        return {
          deleted: data.deleted,
          kept: data.kept.map(({ release, reason }) => ({ name: release.title.display.value, reason: releaseReasons[reason] })),
        };
      }}
      stale={["listReleases", "releaseSummary"]}
    />
  );
}

export function DeleteArtists(picks: Picks) {
  return (
    <DeleteSeveral
      {...picks}
      one="Artist"
      many="Artists"
      consequences={(count) =>
        `No Release or Track credits ${count === 1 ? "it" : "them"}, so nothing else changes.`
      }
      request={async (ids, dryRun) => {
        const { data } = await deleteArtists({ body: { artist_ids: ids, dry_run: dryRun }, throwOnError: true });
        return {
          deleted: data.deleted,
          kept: data.credited.map((artist) => ({ name: artist.name.display.value, reason: credited })),
        };
      }}
      stale={["listArtists", "artistSummary"]}
    />
  );
}
