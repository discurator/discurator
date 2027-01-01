// What a Scan changed (#79; design: "Scan · what a rescan changed"): every
// change in order, a hundred at a time, each kind a filter with its count
// from the Scan's summary. Each row is the server's own message at once;
// the Release it is about fills in its title as it loads (lazily, only the
// rows shown, cached with the rest of the app), so the list never waits.

import { useInfiniteQuery, useQueries, useQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import {
  Button,
  Code,
  ItemRow,
  ItemRows,
  type ListFilter,
  ListToolbar,
  type RowAction,
  Row,
  StatusCell,
  SummaryLine,
} from "kumimono";
import { DiscAlbum, FolderTree, ScanSearch } from "lucide-react";
import type { ReactNode } from "react";

import type { ChangeKind, Scan, ScanChange } from "@/client";
import { listScanChanges } from "@/client";
import { getReleaseOptions, listMediaLibraryScansOptions } from "@/client/@tanstack/react-query.gen";
import { NoneMatch } from "@/components/browse/list-parts";
import { EmptyState, ErrorAlert, RowsSkeleton } from "@/components/states";
import { clock, day, errorMessage, formatNumber } from "@/lib/format";
import { stoppedInline } from "@/lib/stopped";

import { changeKinds } from "./scan-search";

const kindNames: Record<ChangeKind, string> = {
  forgotten: "Forgotten",
  missing: "Missing",
  changed: "Changed",
  moved: "Moved",
  found: "Found",
  gone: "Gone",
};

/** Kinds that may need the Administrator: a Holding gone, a file gone or changed. */
const warning = new Set<ChangeKind>(["forgotten", "missing", "changed"]);

function count(scan: Scan, kind: ChangeKind): number | undefined {
  const s = scan.summary;
  if (!s) return undefined;
  return { forgotten: s.forgotten, missing: s.missing, changed: s.changed, moved: s.moved, found: s.found_albums, gone: s.gone_albums }[
    kind
  ];
}

const pageSize = 100;

export function ScanChanges({
  libraryId,
  scanId,
  kind,
  quickFilter,
  onScan,
  onKind,
}: {
  libraryId: number;
  /** The Scan tab's views, which start the toolbar. */
  quickFilter: ReactNode;
  /** The Scan to show; the latest when not given. */
  scanId: number | undefined;
  kind: ChangeKind | undefined;
  onScan: (id: number | undefined) => void;
  onKind: (kind: ChangeKind | undefined) => void;
}) {
  const scans = useQuery(listMediaLibraryScansOptions({ path: { id: libraryId }, query: { limit: 20 } }));
  const scan = scans.data?.find((s) => s.id === scanId) ?? scans.data?.[0];
  const changes = useInfiniteQuery({
    queryKey: ["scanChanges", scan?.id, kind],
    enabled: scan != null,
    initialPageParam: 0,
    queryFn: async ({ pageParam }) => {
      const { data } = await listScanChanges({
        path: { id: scan!.id },
        query: { kind, after: pageParam, limit: pageSize },
        throwOnError: true,
      });
      return data;
    },
    getNextPageParam: (last) => (last.length === pageSize ? last[last.length - 1].id : undefined),
  });
  const rows = changes.data?.pages.flat() ?? [];
  // Each Release once, only those on the rows shown.
  const releaseIds = [...new Set(rows.map((r) => r.release_id).filter((id): id is number => id != null))];
  const releases = useQueries({
    queries: releaseIds.map((id) => ({ ...getReleaseOptions({ path: { id } }), retry: false, staleTime: 60_000 })),
  });
  const titles = new Map<number, string>();
  releaseIds.forEach((id, i) => {
    const data = releases[i]?.data;
    if (data) titles.set(id, data.title.display.value);
  });

  const filters: ListFilter[] = [];
  if (scan) {
    filters.push(
      {
        id: "scan",
        type: "single",
        label: "Scan",
        options: (scans.data ?? []).map((s) => ({
          value: String(s.id),
          label: scanName(s),
          detail: s.state === "succeeded" ? undefined : scanState(s),
        })),
        value: scanId != null && scan.id === scanId ? String(scanId) : undefined,
        onValueChange: (id) => onScan(id == null ? undefined : Number(id)),
      },
      {
        id: "kind",
        type: "single",
        label: "Kind of change",
        options: changeKinds
          .filter((k) => k === kind || count(scan, k))
          .map((k) => ({ value: k, label: kindNames[k], count: count(scan, k) })),
        value: kind,
        onValueChange: (picked) => onKind(picked as ChangeKind | undefined),
        empty: "It changed nothing.",
      },
    );
  }

  return (
    <>
      <ListToolbar quickFilter={quickFilter} filters={filters} onReset={() => onScan(undefined)} />
      {scans.isPending ? (
        <RowsSkeleton rows={6} />
      ) : scans.isError ? (
        <ErrorAlert title="Couldn't load the Scans" onRetry={() => void scans.refetch()}>
          {errorMessage(scans.error)}
        </ErrorAlert>
      ) : !scan ? (
        <EmptyState icon={ScanSearch} title="No Scans yet">
          A Scan lists here everything it changed: Holdings forgotten or moved, files changed or missing, Found albums new or gone.
        </EmptyState>
      ) : (
        <>
          <SummaryLine
            parts={[
              `Scan of ${scanName(scan)}`,
              scan.state !== "succeeded" && scanState(scan),
              scan.summary && `${formatNumber(scan.summary.files)} files`,
              scan.summary && `${formatNumber(scan.summary.intact)} intact`,
            ]}
          />
          {changes.isError ? (
            <ErrorAlert title="Couldn't load the changes" onRetry={() => void changes.refetch()}>
              {errorMessage(changes.error)}
            </ErrorAlert>
          ) : changes.isPending ? (
            <RowsSkeleton rows={6} />
          ) : rows.length === 0 ? (
            <NoChanges scan={scan} filtered={kind != null} picked={scanId != null} onReset={() => onScan(undefined)} />
          ) : (
            <ItemRows label="Changes">
              {rows.map((change) => (
                <ChangeRow
                  key={change.id}
                  change={change}
                  libraryId={libraryId}
                  title={change.release_id != null ? titles.get(change.release_id) : undefined}
                />
              ))}
            </ItemRows>
          )}
          {changes.hasNextPage && (
            <Row>
              <Button icon="chevronDown" busy={changes.isFetchingNextPage} onClick={() => void changes.fetchNextPage()}>
                Show more
              </Button>
            </Row>
          )}
        </>
      )}
    </>
  );
}

/** Why the list is empty, with the way back when a filter is what emptied it. */
function NoChanges({
  scan,
  filtered,
  picked,
  onReset,
}: {
  scan: Scan;
  /** Only one kind of change is asked for. */
  filtered: boolean;
  /** This Scan was picked from Filters, and isn't just the latest. */
  picked: boolean;
  onReset: () => void;
}) {
  if (filtered) return <NoneMatch what="changes" onReset={onReset} />;
  return (
    <EmptyState
      icon={ScanSearch}
      title="This Scan changed nothing"
      actions={
        picked && (
          <Button icon="reset" onClick={onReset}>
            Reset filters
          </Button>
        )
      }
    >
      {scan.state !== "succeeded" && "It didn't finish."}
    </EmptyState>
  );
}

/** How a Scan that didn't finish ended, inside a line: "failed", "stopped by User". */
function scanState(scan: Scan): string {
  return scan.state === "cancelled" ? stoppedInline(scan.stopped_by) : scan.state;
}

/** "11 Dec 2026, 03:00". */
function scanName(scan: Scan): string {
  return `${day(scan.created_at)}, ${clock(scan.created_at)}`;
}

/** Where a change leads: the Holding, the Release, or the Found album to review. */
function leadsTo(change: ScanChange, libraryId: number): RowAction | undefined {
  if (change.holding_id != null && change.kind !== "forgotten") {
    return {
      label: "Open Holding",
      icon: FolderTree,
      link: <Link to="/media-libraries/$id" params={{ id: libraryId }} search={{ holding: change.holding_id }} />,
    };
  }
  if (change.release_id != null) {
    return { label: "Open Release", icon: DiscAlbum, link: <Link to="/releases/$id" params={{ id: change.release_id }} /> };
  }
  if (change.found_album_id != null && change.kind === "found") {
    return {
      label: "Review it",
      link: <Link to="/media-libraries/$id/scan" params={{ id: libraryId }} search={{ album: change.found_album_id }} />,
    };
  }
  return undefined;
}

function ChangeRow({ change, libraryId, title }: { change: ScanChange; libraryId: number; title: string | undefined }) {
  return (
    <ItemRow
      title={title ?? change.message}
      description={title && change.message}
      status={<StatusCell tone={warning.has(change.kind) ? "warning" : "neutral"}>{kindNames[change.kind]}</StatusCell>}
      action={leadsTo(change, libraryId)}
    >
      {(change.path || change.from_path) && (
        <>
          {change.path && <Code>{change.path}</Code>}
          {change.from_path && (
            <>
              {change.path && " "}from <Code>{change.from_path}</Code>
            </>
          )}
        </>
      )}
    </ItemRow>
  );
}
