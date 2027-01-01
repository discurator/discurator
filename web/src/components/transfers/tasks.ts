// The status bar's Transfers (#522): one task each while it copies or
// removes. Waiting for an offline Agent shows muted, as a queued job does,
// since it isn't waiting for the User. `transfer_changed` keeps it current.

import { useQuery } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { ArrowLeftRight } from "lucide-react";

import { listTransfersOptions } from "@/client/@tanstack/react-query.gen";
import { useMediaLibraries } from "@/components/jobs/hooks";
import type { StatusTask } from "@/components/status-bar/tasks";
import { activeStates, progressOf, shortName, useTransferFolders } from "@/components/transfers/transfers";
import { useIsAdmin } from "@/lib/admin";
import { formatNumber } from "@/lib/format";

export function useTransferTasks(): StatusTask[] {
  const admin = useIsAdmin();
  const { data } = useQuery({
    ...listTransfersOptions({ query: { state: [...activeStates], limit: 20 } }),
    enabled: admin,
  });
  const libraries = useMediaLibraries();
  const navigate = useNavigate();
  const transfers = admin ? (data?.transfers ?? []) : [];
  const folders = useTransferFolders(transfers);
  return transfers.map((t) => {
    const verb = t.state === "removing" ? "Removing the old files of" : { copy: "Copying", move: "Moving", rip: "Moving a Rip of", follow: "Mirroring", restore: "Restoring" }[t.kind];
    const to = libraries.get(t.target_media_library_id)?.name;
    const waiting = !!t.waiting_for;
    return {
      id: `transfer-${t.id}`,
      kind: "transfer",
      label: `${verb} ${shortName(folders.get(t.id), t)}${t.state === "copying" && to ? ` to ${to}` : ""}`,
      context: waiting
        ? `waiting for ${t.waiting_for}`
        : `${formatNumber(t.placed)} of ${formatNumber(t.files)} ${t.files === 1 ? "file" : "files"}`,
      state: waiting ? "queued" : "running",
      progress: waiting ? undefined : progressOf(t),
      action: { label: "Open", icon: ArrowLeftRight, onSelect: () => void navigate({ to: "/jobs/transfers" }) },
    };
  });
}
