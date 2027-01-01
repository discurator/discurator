// Starting a bulk job on picked Holdings (#524; design: "Bulk · the picks bar
// above the table"). Rename, fix tags, ReplayGain and verify go straight to
// their dry run, which is the confirmation; copy and move ask first for the
// library to go to, and a move what to do with files left behind. Each opens
// the bulk job's page under Jobs › Bulk jobs. An Administrator's.

import { useMutation, useQuery } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { Button, Dialog, Field, Menu, MenuItem, RadioCards, Select, Text, toast } from "kumimono";
import { AudioLines, Copy, FileCheck, FlaskConical, FolderInput, Tags, TextCursorInput } from "lucide-react";
import { useEffect, useState } from "react";

import type { BulkAction, LeftBehindChoice, MediaLibrary } from "@/client";
import { createBulkJobMutation, listAgentsOptions, listMediaLibrariesOptions } from "@/client/@tanstack/react-query.gen";
import { holdings } from "@/components/bulk/text";
import { isAdminOnly } from "@/lib/admin";
import { errorMessage } from "@/lib/format";

export type NewBulk = {
  action: BulkAction;
  ids: number[];
  left_behind?: LeftBehindChoice;
  target?: number | null;
};

/** Make a bulk job in `library` and open its page; `replace` for planning one again. */
export function useStartBulkJob(library: { id: number }, replace = false) {
  const navigate = useNavigate();
  const create = useMutation({
    ...createBulkJobMutation(),
    onSuccess: (job) => void navigate({ to: "/jobs/bulk/$id", params: { id: job.id }, replace }),
    onError: (error) => {
      if (isAdminOnly(error)) return;
      toast.danger("Couldn't plan the Bulk job", { description: errorMessage(error) });
    },
  });
  const start = ({ action, ids, left_behind, target }: NewBulk) =>
    create.mutateAsync({
      path: { id: library.id },
      body: { action, holding_ids: ids, left_behind, target_media_library_id: target ?? null },
    });
  return { start, pending: create.isPending };
}

/**
 * The picks bar's actions on `count` Holdings. `resolveIds` gives their ids:
 * the picks, or all that match the list's filters, asked of the server.
 */
export function BulkActions({
  library,
  count,
  resolveIds,
}: {
  library: MediaLibrary;
  count: number;
  resolveIds: () => Promise<number[]>;
}) {
  const { start, pending } = useStartBulkJob(library);
  // The action being started: asking for all that match can take a while.
  const [resolving, setResolving] = useState<BulkAction>();
  const [transfer, setTransfer] = useState<"copy" | "move">();
  const busy = pending || resolving != null;
  const starting = (action: BulkAction) => ({ disabled: busy, busy: resolving === action });
  const run = async (action: BulkAction, extra: Partial<NewBulk> = {}) => {
    setResolving(action);
    let ids: number[];
    try {
      ids = await resolveIds();
    } catch (error) {
      if (!isAdminOnly(error)) toast.danger("Couldn't get the picked Holdings", { description: errorMessage(error) });
      return;
    } finally {
      setResolving(undefined);
    }
    // A refusal is the mutation's to say.
    await start({ action, ids, ...extra }).catch(() => undefined);
  };
  return (
    <>
      <Button icon={TextCursorInput} {...starting("rename")} onClick={() => void run("rename")}>
        Rename…
      </Button>
      <Button icon={Tags} {...starting("fix_tags")} onClick={() => void run("fix_tags")}>
        Fix tags…
      </Button>
      <Button icon={Copy} {...starting("copy")} onClick={() => setTransfer("copy")}>
        Copy to…
      </Button>
      <Button icon={FolderInput} {...starting("move")} onClick={() => setTransfer("move")}>
        Move to…
      </Button>
      <Menu
        align="end"
        trigger={
          <Button
            aria-label="More Bulk jobs"
            disabled={busy}
            busy={resolving === "replay_gain" || resolving === "verify"}
          >
            More
          </Button>
        }
      >
        <MenuItem icon={AudioLines} onSelect={() => void run("replay_gain")}>Write ReplayGain…</MenuItem>
        <MenuItem icon={FileCheck} onSelect={() => void run("verify")}>Verify files…</MenuItem>
      </Menu>
      <TransferDialog
        action={transfer}
        library={library}
        count={count}
        busy={busy}
        onOpenChange={(open) => !open && setTransfer(undefined)}
        onPlan={(target, left_behind) => void run(transfer!, { target, left_behind })}
      />
    </>
  );
}

/** The library to copy or move to (never a Mirror, which takes only its source's files), and for a move what becomes of files left behind: both dialogs' state. */
export function useTransferChoice(library: MediaLibrary, open: boolean) {
  const libraries = useQuery({ ...listMediaLibrariesOptions(), enabled: open }).data ?? [];
  const agents = useQuery({ ...listAgentsOptions(), enabled: open }).data ?? [];
  const others = libraries.filter((l) => l.id !== library.id && !l.follows);
  const [target, setTarget] = useState<string>();
  const [leftBehind, setLeftBehind] = useState<LeftBehindChoice>("leave");
  useEffect(() => {
    if (open) setLeftBehind("leave");
  }, [open]);
  const picked = others.find((l) => String(l.id) === target) ?? others[0];
  return { library, others, agents, picked, setTarget, leftBehind, setLeftBehind };
}

/** The fields of `useTransferChoice`: To, and for a move the files that aren't the Holdings'. */
export function TransferChoices({
  choice,
  move,
}: {
  choice: ReturnType<typeof useTransferChoice>;
  move: boolean;
}) {
  const { library, others, agents, picked, setTarget, leftBehind, setLeftBehind } = choice;
  const agentOf = (l: MediaLibrary) => agents.find((a) => a.id === l.agent_id);
  const pickedAgent = picked && agentOf(picked);
  const sameAgent = picked?.agent_id === library.agent_id;
  if (others.length === 0) {
    return <Text muted>There's no other Media library to {move ? "move" : "copy"} to.</Text>;
  }
  return (
    <>
      <Field
        label="To"
        hint={
          sameAgent
            ? "On one Agent, files on one filesystem are hard-linked, so a copy takes no more room."
            : `Between two Agents the files go through the server, 2 GB at a time, and wait while either Agent is offline.${pickedAgent && !pickedAgent.online ? ` ${pickedAgent.name} is offline now.` : ""}`
        }
      >
        <Select
          value={picked ? String(picked.id) : undefined}
          onValueChange={setTarget}
          options={others.map((l) => ({
            value: String(l.id),
            label: l.name,
            detail: `on ${agentOf(l)?.name ?? "…"}, ${l.agent_id === library.agent_id ? "the same Agent" : "another Agent"}`,
          }))}
        />
      </Field>
      {move && (
        <RadioCards
          label="Files in the folders that aren't the Holdings'"
          value={leftBehind}
          onValueChange={(v) => setLeftBehind(v as LeftBehindChoice)}
          options={[
            {
              value: "leave",
              label: "Leave them where they are",
              description: "The old folder stays, holding only those.",
            },
            {
              value: "bring",
              label: "Bring them along",
              description: "They move with the Holding and become its Extra files.",
            },
            {
              value: "trash",
              label: "Put them in the trash",
              description: `${library.name}'s trash, until it's emptied.`,
            },
          ]}
        />
      )}
    </>
  );
}

/** The last of `value` that there was, for a dialog to keep while it closes. */
export function useLast<T>(value: T | undefined): T | undefined {
  const [last, setLast] = useState(value);
  if (value !== undefined && value !== last) setLast(value);
  return value ?? last;
}

/** Copy or move picked Holdings: the library to go to and, for a move, what becomes of files left behind. */
function TransferDialog({
  action,
  library,
  count,
  busy,
  onOpenChange,
  onPlan,
}: {
  action: "copy" | "move" | undefined;
  library: MediaLibrary;
  count: number;
  busy: boolean;
  onOpenChange: (open: boolean) => void;
  onPlan: (target: number, leftBehind: LeftBehindChoice) => void;
}) {
  const open = action != null;
  const choice = useTransferChoice(library, open);
  const move = useLast(action) === "move";
  return (
    <Dialog
      open={open}
      onOpenChange={onOpenChange}
      title={`${move ? "Move" : "Copy"} ${holdings(count)} to another Media library`}
      description={
        move
          ? `Their files go where the other library's patterns name them, then the old ones go to ${library.name}'s trash. A copy would keep them here too, as a second Holding of each Release.`
          : `A second Holding of each Release, named by the other library's patterns. ${library.name} keeps its files as they are.`
      }
      start={`A dry run first: nothing ${move ? "moves" : "is copied"} until you say so.`}
      action={
        <Button
          icon={FlaskConical}
          variant="primary"
          disabled={busy || !choice.picked}
          onClick={() => choice.picked && onPlan(choice.picked.id, move ? choice.leftBehind : "leave")}
        >
          {`Plan the ${move ? "move" : "copy"}`}
        </Button>
      }
    >
      <TransferChoices choice={choice} move={move} />
    </Dialog>
  );
}
