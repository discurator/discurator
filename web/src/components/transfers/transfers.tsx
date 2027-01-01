// Transfers (#522): a Holding copied or moved to another library, or a Rip
// going into another Agent's library, as Jobs › Transfers and the status bar
// show them. On one Agent the files are linked or copied in place; between
// two they go through the server's spool, and wait while either is offline.

import { useMutation, useQueries } from "@tanstack/react-query";
import { toast } from "kumimono";
import type { ReactNode } from "react";

import type { Agent, ListTransfersData, MediaLibrary, Transfer, WaitingOn } from "@/client";
import { cancelTransferMutation, getHoldingOptions, retryTransferMutation } from "@/client/@tanstack/react-query.gen";
import { code } from "@/components/catalogue/facts";
import type { JobsTab } from "@/components/jobs/jobs";
import { type State, StateCell, states, stopped } from "@/components/jobs/states";
import { isAdminOnly } from "@/lib/admin";
import { bytes, errorMessage, formatNumber } from "@/lib/format";

export const activeStates = ["copying", "removing"] as const;

/** The states each tab of Jobs › Transfers lists, as Jobs' own tabs do; All lists every one. */
export const tabStates: Record<JobsTab, NonNullable<ListTransfersData["query"]>["state"]> = {
  active: [...activeStates],
  finished: ["succeeded", "cancelled"],
  failed: ["failed"],
  all: undefined,
};

function n(value: number): string {
  return formatNumber(value);
}

/** "Copy · on nas", "Move · between Agents", "Rip · from desk". */
export function kindLine(transfer: Transfer, agents: Map<number, Agent>): ReactNode {
  const kind = { copy: "Copy", move: "Move", rip: "Rip", follow: "Mirror", restore: "Restore" }[transfer.kind];
  const agent = code(agents.get(transfer.source_agent_id)?.name);
  if (transfer.kind === "rip") {
    return (
      <>
        {kind} · from {agent ?? "its Agent"}
      </>
    );
  }
  if (transfer.relayed) return `${kind} · between Agents`;
  return (
    <>
      {kind} · on {agent ?? "one Agent"}
    </>
  );
}

/** "NAS library on nas"; for a Rip, its Agent's spool. */
export function fromLine(transfer: Transfer, libraries: Map<number, MediaLibrary>, agents: Map<number, Agent>): ReactNode {
  const agent = agents.get(transfer.source_agent_id)?.name;
  if (transfer.source_media_library_id == null) return <>{code(agent) ?? "Its Agent"}, its spool</>;
  const library = libraries.get(transfer.source_media_library_id)?.name ?? "A Media library";
  return onAgent(library, transfer.relayed ? agent : undefined);
}

export function toLine(transfer: Transfer, libraries: Map<number, MediaLibrary>, agents: Map<number, Agent>): ReactNode {
  const library = libraries.get(transfer.target_media_library_id)?.name ?? "A Media library";
  const agent = agents.get(transfer.target_agent_id)?.name;
  return onAgent(library, transfer.relayed ? agent : undefined);
}

/** "NAS library on nas", or the library alone. */
function onAgent(library: string, agent: string | undefined): ReactNode {
  return agent ? (
    <>
      {library} on {code(agent)}
    </>
  ) : (
    library
  );
}

/** "15 of 24 files". */
export function filesLine(transfer: Transfer): string {
  return `${n(transfer.placed)} of ${n(transfer.files)} ${transfer.files === 1 ? "file" : "files"}`;
}

/** "15 of 24 files · 430 MB of 688 MB", and between Agents how many are at the server. */
export function progressLine(transfer: Transfer): string {
  const parts = [filesLine(transfer)];
  if (transfer.bytes > 0) parts.push(`${bytes(transfer.placed_bytes)} of ${bytes(transfer.bytes)}`);
  if (transfer.relayed && transfer.spooled > 0 && transfer.state === "copying") parts.push(`${n(transfer.spooled)} at the server`);
  if (transfer.kind === "move" && transfer.switched && transfer.state !== "succeeded") parts.push("its Holding is in the new library now");
  return parts.join(" · ");
}

export function progressOf(transfer: Transfer): number {
  return transfer.files > 0 ? transfer.placed / transfer.files : 0;
}

/** Whether it's still copying or removing, or waiting to. */
export function isActive(transfer: Transfer): boolean {
  return transfer.state === "copying" || transfer.state === "removing";
}

const waits: Record<WaitingOn, State> = {
  agent: states.waitingForAgent,
  space: states.waitingForSpace,
  hours: states.waitingForHours,
  admin: states.waitingForAdmin,
  retry: states.waitingToRetry,
};

/** Its state, or what it waits for: an offline Agent, room in the server's spool, its library's hours, an Administrator's answer. */
export function TransferState({ transfer }: { transfer: Transfer }) {
  return <StateCell state={stateOf(transfer)} />;
}

function stateOf(transfer: Transfer): State {
  if (transfer.waiting_on && isActive(transfer)) return waits[transfer.waiting_on] ?? states.queued;
  switch (transfer.state) {
    case "succeeded":
      return states.done;
    case "cancelled":
      return stopped(transfer.stopped_by);
    default:
      return states[transfer.state];
  }
}

/** Why it waits, why it failed, or what became of it, or of what it had placed. */
export function stateNote(transfer: Transfer): string | undefined {
  if (transfer.state === "failed") return transfer.error ?? undefined;
  if (transfer.waiting_for && isActive(transfer)) return `for ${transfer.waiting_for}`;
  if (transfer.state === "removing") return "its old files, to the trash";
  if (transfer.state === "cancelled") {
    if (transfer.error) return transfer.error;
    return keepsPlaced(transfer) ? undefined : "what it had placed went to the trash";
  }
  if (transfer.state === "succeeded" && transfer.kind === "rip") return "finished as a new Holding";
  return undefined;
}

/** Whether files it has put back in a Holding stay once it's stopped: a restore's do. */
function keepsPlaced(transfer: Transfer): boolean {
  return transfer.kind === "restore" || transfer.kind === "follow";
}

/**
 * Whether a User can stop it: a move that has switched its Holding can't go
 * back, and a Mirror's own the server brings in step by itself.
 */
export function stoppable(transfer: Transfer): boolean {
  return isActive(transfer) && !transfer.switched && transfer.kind !== "follow";
}

/** What happens to the files once it's stopped. */
export function stopConsequence(transfer: Transfer, target: string): string {
  if (transfer.kind === "restore") {
    return `The files it has put back in a Holding of ${target} stay there. A Holding it was making again goes to that library's trash.`;
  }
  return `What it has placed in ${target} goes to that library's trash. The files it comes from stay as they are.`;
}

/** What it carries: each Transfer's Holding's folder, by Transfer id. */
export function useTransferFolders(transfers: Transfer[]): Map<number, string> {
  const ids = [...new Set(transfers.map((t) => t.holding_id ?? t.target_holding_id).filter((id): id is number => id != null))];
  const holdings = useQueries({ queries: ids.map((id) => ({ ...getHoldingOptions({ path: { id } }), staleTime: 60_000 })) });
  const folders = new Map(ids.map((id, i) => [id, holdings[i]?.data?.folder]));
  const out = new Map<number, string>();
  for (const t of transfers) {
    const folder = folders.get(t.holding_id ?? t.target_holding_id ?? -1);
    if (folder) out.set(t.id, folder);
  }
  return out;
}

/** The folder's last part: "2014 - Ghost Notes". */
export function shortName(folder: string | undefined, transfer: Transfer): string {
  if (!folder) return transfer.kind === "rip" ? "A Rip" : `Transfer ${transfer.id}`;
  return folder.split("/").filter(Boolean).pop() ?? folder;
}

export function useTransferActions() {
  const onError = (what: string) => (error: unknown) =>
    !isAdminOnly(error) && toast.danger(`Couldn't ${what} it`, { description: errorMessage(error) });
  const retry = useMutation({ ...retryTransferMutation(), onError: onError("retry") });
  const stop = useMutation({ ...cancelTransferMutation(), onError: onError("stop") });
  return { retry, stop };
}
