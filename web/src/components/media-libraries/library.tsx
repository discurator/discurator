// What the Media libraries section (#502) says of a library itself: its
// Agent, its last Scan, and the Found albums waiting for an Administrator; and
// the way to its page from its settings.

import { useQueries } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { Badge, Button, Code, Presence, Time, ToneText } from "kumimono";
import { FolderTree, TriangleAlert } from "lucide-react";

import type { Agent, MediaLibrary } from "@/client";
import { listFoundAlbumsOptions } from "@/client/@tanstack/react-query.gen";
import { PageActions } from "@/components/shell/page-slots";
import { formatNumber } from "@/lib/format";
import { stoppedInline } from "@/lib/stopped";

/** The Agent's name, and whether it's online. */
export function AgentPresence({ agent }: { agent: Agent | undefined }) {
  return (
    <Presence online={!!agent?.online}>
      {agent ? <Code>{agent.name}</Code> : "…"}
      {agent && !agent.online && " · Offline"}
    </Presence>
  );
}

/** "Scanning · 38,204 files", "Scanned 3 days ago", "Scan failed yesterday", "Never scanned"; `prefix` is "Scanned ". */
export function LastScan({ library, prefix }: { library: MediaLibrary; prefix: string }) {
  const scan = library.last_scan;
  if (!scan) return "Never scanned";
  if (scan.state === "running") {
    return (
      <ToneText tone="info">
        Scanning · {formatNumber(scan.files)} {scan.files === 1 ? "file" : "files"}
      </ToneText>
    );
  }
  const when = <Time value={scan.finished_at ?? scan.created_at} display="relative" />;
  if (scan.state === "failed") {
    return (
      <ToneText tone="danger">
        {prefix}Scan failed {when}
      </ToneText>
    );
  }
  return (
    <>
      {prefix}
      {scan.state === "cancelled" && `Scan ${stoppedInline(scan.stopped_by)} `}
      {when}
    </>
  );
}

/** For an Administrator: each library's Found albums waiting to be confirmed or ignored, by id. */
export function useWaitingAlbums(libraries: MediaLibrary[] | undefined, admin: boolean): Map<number, number> {
  const counts = useQueries({
    queries: (admin ? (libraries ?? []) : []).map((library) =>
      listFoundAlbumsOptions({ path: { id: library.id }, query: { state: "pending", limit: 1 } }),
    ),
  });
  const out = new Map<number, number>();
  (admin ? (libraries ?? []) : []).forEach((library, i) => {
    const total = counts[i]?.data?.total;
    if (total != null) out.set(library.id, total);
  });
  return out;
}

/** A warning when its Agent doesn't allow its root. */
export function RootBadge({ library }: { library: MediaLibrary }) {
  if (library.root_allowed) return null;
  return (
    <Badge tone="warning" icon={TriangleAlert}>
      Root not allowed
    </Badge>
  );
}

/**
 * From its settings to its own page, which has Settings the other way
 * (#1303). In the page header: with it, the heading's buttons don't fit a phone.
 */
export function OpenLibrary({ library }: { library: MediaLibrary }) {
  return (
    <PageActions>
      <Button icon={FolderTree} link={<Link to="/media-libraries/$id" params={{ id: library.id }} />}>
        Open Media library
      </Button>
    </PageActions>
  );
}
