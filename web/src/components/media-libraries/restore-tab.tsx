// A Mirror's Restore tab (#1202, #1178; design: "The Restore tab"), an
// Administrator's: what its source has lost and it still has. Holdings removed
// from the source while they're in the Mirror's trash, those it kept, and the
// source's files found damaged or missing, a row for each file. What is
// picked becomes a dry run, a Bulk job of its own (`components/bulk/restore.tsx`).

import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import {
  Button,
  EmptyState,
  EmptyValue,
  type ListColumn,
  ListToolbar,
  ListView,
  MenuItem,
  Notice,
  PicksBar,
  QuickFilter,
  type RowActions,
  StatusCell,
  Text,
  TextCell,
  TitleCell,
  toast,
  useRowsPerPage,
} from "kumimono";
import { ArchiveRestore, ArrowLeftRight, CircleCheck, DiscAlbum, History } from "lucide-react";
import { useCallback, useState } from "react";

import {
  type DamagedFile,
  type FileVerification,
  listMediaLibraryRestorableIds,
  type Restorable,
  type RestorableSort,
  type RestoreItem,
} from "@/client";
import { listMediaLibraryRestorableOptions } from "@/client/@tanstack/react-query.gen";
import { kitSorts, loadError, NoneMatch, Paging, sortId, sortOf } from "@/components/browse/list-parts";
import { pageCount, usePaging } from "@/components/browse/paging";
import type { SortOptions } from "@/components/browse/sort";
import { useMediaLibraries } from "@/components/jobs/hooks";
import { count, type Mirror } from "@/components/media-libraries/mirrors";
import { RemoveKept } from "@/components/media-libraries/removals";
import { type RestoreSearch, type RestoreView, validateRestoreSearch, viewKinds } from "@/components/media-libraries/restore-search";
import { InTrash, useStartRestore, whyNot } from "@/components/media-libraries/restores";
import { isAdminOnly } from "@/lib/admin";
import { bytes, daysSince, errorMessage, formatNumber, shortDay } from "@/lib/format";

/** A Holding, or one of its files found damaged or missing. */
type Line = { id: string; item: Restorable; file?: DamagedFile };

function linesOf(items: Restorable[]): Line[] {
  return items.flatMap((item): Line[] => {
    if (item.kind === "damaged") {
      return item.damaged_files.map((file) => ({ id: `file:${item.holding_id}:${file.path}`, item, file }));
    }
    return [{ id: item.removed_holding_id != null ? `removed:${item.removed_holding_id}` : `kept:${item.holding_id}`, item }];
  });
}

/** What to ask of the server for the picked lines: a Holding's files go together. */
function itemsOf(picked: Iterable<string>): RestoreItem[] {
  const out: RestoreItem[] = [];
  const files = new Map<number, string[]>();
  for (const id of picked) {
    const [kind, number, ...path] = id.split(":");
    if (kind === "removed") out.push({ removed_holding_id: Number(number) });
    else if (kind === "kept") out.push({ holding_id: Number(number) });
    else files.set(Number(number), [...(files.get(Number(number)) ?? []), path.join(":")]);
  }
  for (const [holding_id, paths] of files) out.push({ holding_id, files: paths });
  return out;
}

const refusal = ({ item, file }: Line) => whyNot(item) ?? file?.why_not ?? undefined;

const sorts: SortOptions<RestorableSort> = {
  options: [
    { sort: "since", order: "desc", label: "Newest first" },
    { sort: "since", order: "asc", label: "Oldest first" },
    { sort: "folder", order: "asc", label: "Folder, A–Z" },
    { sort: "folder", order: "desc", label: "Folder, Z–A" },
  ],
  initial: { sort: "since", order: "desc" },
};

const viewLabels: Record<RestoreView, string> = { removed: "Removed", kept: "Kept", damaged: "Damaged or missing" };

export function RestoreTab({ mirror, search }: { mirror: Mirror; search: RestoreSearch }) {
  const navigate = useNavigate();
  const from = useMediaLibraries().get(mirror.follows.source_media_library_id)?.name ?? "its source";
  const view = search.view ?? "removed";
  const update = useCallback(
    (patch: Partial<RestoreSearch>) =>
      void navigate({
        to: ".",
        search: (prev) => ({ ...validateRestoreSearch(prev), page: undefined, ...patch }),
        replace: "q" in patch,
      }),
    [navigate],
  );
  const onFilter = useCallback((q: string) => update({ q: q.trim() || undefined }), [update]);
  const onPage = useCallback((page: number | undefined) => update({ page }), [update]);
  const reset = () => update({ q: undefined });

  const [size, setSize] = useState<number>();
  const pageSize = useRowsPerPage(size);
  const page = search.page ?? 1;
  const sort = search.sort ? { sort: search.sort, order: search.order ?? "asc" } : sorts.initial;
  const filter = { q: search.q, kind: viewKinds[view] };
  const list = useQuery({
    ...listMediaLibraryRestorableOptions({
      path: { id: mirror.id },
      query: { ...filter, ...sort, limit: pageSize, offset: (page - 1) * pageSize },
    }),
    placeholderData: keepPreviousData,
  });
  const lines = linesOf(list.data?.restorable ?? []);
  const total = list.data?.total ?? 0;
  const counts = list.data?.counts;
  const settled = !!list.data && !list.isPlaceholderData;
  usePaging({ page, pages: pageCount(total, pageSize), settled, onPage });

  // Picks stay across pages; another list is another choice.
  const [selection, setSelection] = useState<Set<string>>(() => new Set());
  const [allMatch, setAllMatch] = useState(false);
  const clear = () => {
    setSelection(new Set());
    setAllMatch(false);
  };
  const listKey = JSON.stringify([mirror.id, filter]);
  const [selectionKey, setSelectionKey] = useState(listKey);
  if (selectionKey !== listKey) {
    setSelectionKey(listKey);
    clear();
  }
  const pickable = lines.filter((line) => !refusal(line));
  // Many at once leave out a file that looks edited: that one is picked by itself.
  const many = pickable.filter((line) => !line.file?.only_by_name).map((line) => line.id);
  const edited = new Set(pickable.filter((line) => line.file?.only_by_name).map((line) => line.id));
  const onSelection = (next: Set<string>) => {
    const added = [...next].filter((id) => !selection.has(id));
    if (added.length > 1) for (const id of added) if (edited.has(id)) next.delete(id);
    setSelection(new Set(next));
    setAllMatch(false);
  };
  const picked = allMatch ? total : selection.size;

  const { start, pending } = useStartRestore();
  const [resolving, setResolving] = useState(false);
  const restorePicked = async () => {
    let items = itemsOf(selection);
    if (allMatch) {
      setResolving(true);
      try {
        const { data } = await listMediaLibraryRestorableIds({ path: { id: mirror.id }, query: filter, throwOnError: true });
        items = data.items;
      } catch (error) {
        if (!isAdminOnly(error)) toast.danger("Couldn't get what is picked", { description: errorMessage(error) });
        return;
      } finally {
        setResolving(false);
      }
    }
    await start(mirror.id, items).catch(() => undefined);
  };

  const actions = (line: Line): RowActions => {
    const { item } = line;
    const undo = item.undo_change_set_id;
    return {
      ...(undo != null && {
        action: { label: "Open Change", icon: History, link: <Link to="/recent-changes" search={{ set: undo }} /> },
      }),
      ...(item.transfer_state === "failed" && {
        action: { label: "Open Transfers", icon: ArrowLeftRight, link: <Link to="/jobs/transfers" search={{ view: "failed" }} /> },
      }),
      menu: (
        <>
          <MenuItem
            icon={ArchiveRestore}
            disabled={!!refusal(line) || pending}
            onSelect={() => void start(mirror.id, itemsOf([line.id])).catch(() => undefined)}
          >
            Restore…
          </MenuItem>
          {/* A deleted Release has no page. */}
          {item.artist_credit && (
            <MenuItem icon={DiscAlbum} link={<Link to="/releases/$id" params={{ id: item.release_id }} />}>
              Open Release
            </MenuItem>
          )}
        </>
      ),
    };
  };

  const kept = (counts?.kept ?? 0) + (counts?.waiting ?? 0);
  const views: { value: RestoreView; count: number | undefined }[] = [
    { value: "removed", count: counts?.removed },
    ...(kept > 0 || view === "kept" ? [{ value: "kept" as const, count: counts && kept }] : []),
    { value: "damaged", count: counts?.damaged },
  ];
  const last = mirror.follows.last_answer;
  const noun = view === "damaged" ? "files" : "Holdings";
  return (
    <>
      <Text size="small" muted>
        What {from} has lost and this Mirror still has. A restore starts with a dry run, and leaves the Mirror's own files
        until it's done.
      </Text>
      <ListToolbar
        quickFilter={
          <QuickFilter
            label="What to restore"
            value={view}
            onValueChange={(value) => update({ view: value === "removed" ? undefined : (value as RestoreSearch["view"]) })}
            choices={views.map(({ value, count: n }) => ({ value, label: viewLabels[value], count: n }))}
          />
        }
        search={{
          value: search.q ?? "",
          onValueChange: onFilter,
          label: "Filter what can be restored",
          placeholder: "Filter titles and folders…",
        }}
        onReset={reset}
        sort={{ sorts: kitSorts(sorts, {}, false), value: sortId(sort), onValueChange: (id) => update(sortOf<RestorableSort>(id)) }}
      />
      {view === "kept" && !!counts?.waiting && (
        <Notice tone="warning" title={`If ${from}'s disk isn't mounted, mount it instead`}>
          Then scan {from} and confirm its Found albums: they match these again, and nothing needs restoring. Files restored
          without the disk land in the empty folder under it.
        </Notice>
      )}
      {view === "kept" && <RemoveKept mirror={mirror} from={from} />}
      <PicksBar
        count={picked}
        otherPages={allMatch ? 0 : [...selection].filter((id) => !lines.some((line) => line.id === id)).length}
        matching={total}
        allMatchPicked={allMatch}
        pageAllPicked={many.length > 0 && many.every((id) => selection.has(id)) && total > pageSize}
        onSelectAll={() => setAllMatch(true)}
        onClear={clear}
      >
        <Button variant="primary" icon={ArchiveRestore} busy={pending || resolving} onClick={() => void restorePicked()}>
          {`Restore ${formatNumber(picked)}…`}
        </Button>
      </PicksBar>
      <ListView<Line>
        label={view === "damaged" ? "Damaged or missing files" : "Holdings"}
        columns={view === "damaged" ? fileColumns(from) : holdingColumns(view, last?.removals === "keep" ? last.answered_at : undefined)}
        rows={lines}
        getRowId={(line) => line.id}
        getRowLabel={(line) => line.file?.path ?? line.item.title.display.value}
        actions={actions}
        selection={allMatch ? new Set([...selection, ...many]) : selection}
        onSelectionChange={onSelection}
        canSelect={(line) => !refusal(line)}
        loading={list.isPending}
        busy={list.isPlaceholderData}
        error={list.isError ? loadError("what can be restored", list.error, () => void list.refetch()) : undefined}
        empty={
          !settled ? undefined : search.q ? (
            <NoneMatch what={noun} onReset={reset} />
          ) : (
            <Nothing view={view} from={from} days={mirror.trash_retention_days} />
          )
        }
      />
      {lines.length > 0 && (
        // The server pages by Holding, also where each has a row per file.
        <Paging page={page} total={total} limit={pageSize} onPage={onPage} onPageSize={setSize} noun="Holdings" />
      )}
    </>
  );
}

function Nothing({ view, from, days }: { view: RestoreView; from: string; days: number | null | undefined }) {
  if (view === "damaged") {
    return (
      <EmptyState icon={CircleCheck} title="No damaged or missing files">
        Files of {from} that a verify or a Scan finds damaged or missing are listed here, if this Mirror has them intact.
      </EmptyState>
    );
  }
  if (view === "kept") {
    return (
      <EmptyState icon={CircleCheck} title="Nothing is kept">
        This Mirror has nothing that {from} hasn't.
      </EmptyState>
    );
  }
  return (
    <EmptyState icon={CircleCheck} title="Nothing to restore">
      {`Holdings removed from ${from} wait here ${days == null ? "until this Mirror's trash is emptied" : `for ${count(days, "day")}`}.`}
    </EmptyState>
  );
}

const files: ListColumn<Line> = {
  id: "files",
  header: "Files",
  width: "fit",
  phone: "meta",
  cell: ({ item }) => <TextCell>{`${count(item.files, "file")}, ${bytes(item.bytes)}`}</TextCell>,
};

/** "Today", else "27 Dec". */
const dayOf = (at: string) => (daysSince(at) === 0 ? "Today" : shortDay(at));

/** `keptAt` is when an Administrator chose to keep some, for those that don't say. */
function holdingColumns(view: RestoreView, keptAt: string | undefined): ListColumn<Line>[] {
  const title: ListColumn<Line> = {
    id: "title",
    header: "Title",
    width: "main",
    phone: "title",
    cell: ({ item }) => (
      <TitleCell
        detail={whyNot(item) ?? item.artist_credit?.display}
        // Without an Artist its Release was deleted, and has no page.
        {...(item.artist_credit && { link: <Link to="/releases/$id" params={{ id: item.release_id }} /> })}
      >
        {item.title.display.value}
      </TitleCell>
    ),
  };
  if (view === "kept") {
    return [
      title,
      files,
      {
        id: "since",
        header: "Kept",
        width: "fit",
        phone: "status",
        cell: ({ item }) => {
          if (item.kind === "waiting") return <StatusCell tone="warning">Waiting for an answer</StatusCell>;
          const at = item.since ?? keptAt;
          return at ? <TextCell>{dayOf(at)}</TextCell> : <EmptyValue />;
        },
      },
    ];
  }
  return [
    title,
    files,
    { id: "since", header: "Removed", width: "fit", cell: ({ item }) => item.since ? <TextCell>{dayOf(item.since)}</TextCell> : <EmptyValue /> },
    { id: "until", header: "In the trash", width: "fit", phone: "status", cell: ({ item }) => <InTrash until={item.kept_until} /> },
  ];
}

const foundWords: Record<Exclude<FileVerification, "intact">, string> = {
  changed: "Edited",
  audio_changed: "Audio changed",
  missing: "Missing",
};

function fileColumns(from: string): ListColumn<Line>[] {
  return [
    {
      id: "file",
      header: "File",
      width: "main",
      phone: "title",
      cell: (line) => (
        <TitleCell
          mono
          detail={refusal(line) ?? [line.item.title.display.value, line.item.artist_credit?.display].filter(Boolean).join(" · ")}
        >
          {line.file!.path.slice(line.file!.path.lastIndexOf("/") + 1)}
        </TitleCell>
      ),
    },
    { id: "size", header: "Size", width: "fit", align: "end", phone: "meta", cell: ({ file }) => <TextCell>{bytes(file!.size)}</TextCell> },
    {
      id: "found",
      header: `In ${from}`,
      width: "fit",
      phone: "status",
      cell: ({ file }) => (
        // An edit may be meant, so it's no warning.
        <StatusCell tone={file!.only_by_name ? "neutral" : "warning"} detail={`Found ${dayOf(file!.found_at).replace("Today", "today")}`}>
          {file!.found === "intact" ? "Intact" : foundWords[file!.found]}
        </StatusCell>
      ),
    },
  ];
}
