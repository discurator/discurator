// The dry run before a Media library becomes a Mirror in a folder that has
// files already (#1200, #1176; design: "Make … a Mirror of …"): how far the
// folder has been read, then what would become of each file, and the one
// button that starts it. It takes the place of the library's settings until
// it's confirmed or discarded. An Administrator's.

import { keepPreviousData, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import {
  Button,
  Card,
  CheckboxField,
  Code,
  type ListColumn,
  ListToolbar,
  ListView,
  Notice,
  NumberCell,
  ObjectHeader,
  ObjectHeaderSkeleton,
  ProgressBar,
  QuickFilter,
  Stat,
  Stats,
  Text,
  TextCell,
  toast,
  ToneText,
  useIsPhone,
  useRowsPerPage,
} from "kumimono";
import { FileWarning, FolderSync, Trash2, WifiOff } from "lucide-react";
import { useState } from "react";

import type {
  FilesAndBytes,
  FollowDryRun,
  FollowDryRunFile,
  FollowDryRunFileKind,
  FollowDryRunSummary,
  MediaLibrary,
  Removal,
} from "@/client";
import {
  cancelFollowDryRunMutation,
  confirmFollowDryRunMutation,
  getFollowDryRunOptions,
  getFollowDryRunQueryKey,
  listFollowDryRunFilesOptions,
  listFollowDryRunHoldingsOptions,
  startFollowDryRunMutation,
} from "@/client/@tanstack/react-query.gen";
import { loadError, NoneMatch, Paging } from "@/components/browse/list-parts";
import { useAgents, useMediaLibraries } from "@/components/jobs/hooks";
import { AgentPresence } from "@/components/media-libraries/library";
import { aboutTime, count } from "@/components/media-libraries/mirrors";
import { ErrorAlert } from "@/components/states";
import { bytes, errorMessage, formatNumber } from "@/lib/format";
import { keepAnswer } from "@/live/stale";

/** The lists a dry run has: files by what becomes of them, and the Holdings its source hasn't got. */
export type DryRunView = "holdings" | "trash" | "copy" | "moved" | "left_alone" | "stay";
export const dryRunViews: DryRunView[] = ["holdings", "trash", "copy", "moved", "left_alone", "stay"];

export type DryRunSearch = { files?: DryRunView; q?: string; page?: number };

/** The kinds of files a list has: one that takes another's place is both copied and what sends that to the trash. */
const kinds: Record<Exclude<DryRunView, "holdings">, FollowDryRunFileKind[]> = {
  trash: ["replaced"],
  copy: ["copied", "replaced"],
  moved: ["moved"],
  left_alone: ["left_alone"],
  stay: ["kept"],
};

const sum = (a: FilesAndBytes, b: FilesAndBytes): FilesAndBytes => ({ files: a.files + b.files, bytes: a.bytes + b.bytes });

export function FollowDryRunPage({
  library,
  search,
  onSearch,
}: {
  library: MediaLibrary;
  search: DryRunSearch;
  onSearch: (search: DryRunSearch) => void;
}) {
  const run = useQuery(getFollowDryRunOptions({ path: { id: library.id } }));
  if (run.data) return <Loaded library={library} run={run.data} search={search} onSearch={onSearch} />;
  if (run.isPending) return <ObjectHeaderSkeleton />;
  return (
    <ErrorAlert title="Couldn't load the dry run" onRetry={() => void run.refetch()}>
      {errorMessage(run.error)}
    </ErrorAlert>
  );
}

function Loaded({
  library,
  run,
  search,
  onSearch,
}: {
  library: MediaLibrary;
  run: FollowDryRun;
  search: DryRunSearch;
  onSearch: (search: DryRunSearch) => void;
}) {
  const navigate = useNavigate();
  const cache = useQueryClient();
  const agent = useAgents().get(library.agent_id);
  const source = useMediaLibraries().get(run.source_media_library_id);
  const from = source?.name ?? "its source";
  const path = { id: library.id };
  const update = (next: FollowDryRun) => keepAnswer(cache, getFollowDryRunQueryKey({ path }), next);
  // Ticked for one answer: a new one is asked about anew.
  const [ticked, setTicked] = useState<number>();

  const confirm = useMutation({
    ...confirmFollowDryRunMutation(),
    onSuccess: update,
    onError: (error) => {
      toast.danger("Couldn't start it", { description: errorMessage(error) });
      void cache.invalidateQueries({ queryKey: getFollowDryRunQueryKey({ path }) });
    },
  });
  const again = useMutation({
    ...startFollowDryRunMutation(),
    onSuccess: update,
    onError: (error) => toast.danger("Couldn't read the folder again", { description: errorMessage(error) }),
  });
  const discard = useMutation({
    ...cancelFollowDryRunMutation(),
    onSuccess: async () => {
      // One made to be a Mirror is gone with it; another stays as it was.
      if (run.new_library) await navigate({ to: "/settings/media-libraries" });
      void cache.invalidateQueries({ queryKey: [{ _id: "listMediaLibraries" }] });
      if (!run.new_library) void cache.invalidateQueries({ queryKey: [{ _id: "getMediaLibrary", path }] });
      toast.success("Discarded the dry run", { description: "Its folder is as it was." });
    },
    onError: (error) => toast.danger("Couldn't discard the dry run", { description: errorMessage(error) }),
  });

  const { summary, state } = run;
  const answered = summary && (state === "waiting" || state === "confirming") ? summary : undefined;
  const reading = state === "reading";
  const copying = summary ? sum(summary.copied, summary.replaced) : { files: 0, bytes: 0 };
  const removed = summary?.removed_holdings ?? 0;
  const agreed = removed === 0 || ticked === run.revision;
  const label =
    removed > 0
      ? `Make Mirror and trash ${count(removed, "Holding")}`
      : copying.files > 0
        ? `Make Mirror and copy ${count(copying.files, "file")}`
        : "Make Mirror";

  return (
    <>
      <ObjectHeader
        eyebrow="Dry run"
        title={`Make ${library.name} a Mirror of ${from}`}
        summary={[
          <AgentPresence agent={agent} />,
          <Code>{library.root_path}</Code>,
          state === "confirming" ? "Looking at the folder once more" : "Nothing has changed yet",
        ]}
        actions={
          <>
            {answered && (
              <Button
                variant="primary"
                icon={FolderSync}
                busy={confirm.isPending || state === "confirming"}
                disabledReason={agreed ? undefined : "Tick first that its Holdings go to the trash"}
                onClick={() => run.revision != null && confirm.mutate({ path, body: { revision: run.revision } })}
              >
                {label}
              </Button>
            )}
            {state === "failed" && (
              <Button variant="primary" icon="retry" busy={again.isPending} onClick={() => again.mutate({ path })}>
                Retry
              </Button>
            )}
            {state !== "confirming" && (
              <Button icon={reading ? "stop" : "close"} busy={discard.isPending} onClick={() => discard.mutate({ path })}>
                {reading ? "Stop dry run" : "Discard dry run"}
              </Button>
            )}
          </>
        }
      />

      {agent && !agent.online && (reading || state === "confirming") && (
        <Notice tone="warning" icon={WifiOff} title={`${agent.name} is offline`}>
          Reading its folder carries on when it's back.
        </Notice>
      )}
      {state === "failed" && (
        <Notice tone="danger" title="The folder couldn't be read">
          {run.error ?? "Its Agent didn't say why."}
        </Notice>
      )}
      {state === "waiting" && run.error && (
        <Notice tone="warning" title="It couldn't start">
          {run.error}
        </Notice>
      )}
      {state === "waiting" && run.changed && (
        <Notice tone="info" title="This is a new dry run">
          {run.changed === "source" ? from : "The folder"} changed after the first one, so it was worked out again. Nothing
          has been copied, moved or trashed.
        </Notice>
      )}

      {reading && <Reading run={run} from={from} />}
      {answered && (
        <Answer
          // Another answer starts from its first list.
          key={run.revision}
          library={library}
          run={run}
          summary={answered}
          from={from}
          copying={copying}
          ticked={agreed && removed > 0}
          onTick={(on) => setTicked(on ? (run.revision ?? undefined) : undefined)}
          search={search}
          onSearch={onSearch}
        />
      )}
    </>
  );
}

function Reading({ run, from }: { run: FollowDryRun; from: string }) {
  const { read, total } = run;
  return (
    <Card title="Reading the folder">
      <ProgressBar
        label="Reading the folder"
        // By size: a folder's covers are read in no time.
        value={total && total.bytes > 0 ? Math.min(0.99, read.bytes / total.bytes) : undefined}
      />
      <Text>
        {total
          ? `${formatNumber(read.files)} of ${count(total.files, "file")}, ${bytes(read.bytes)} of ${bytes(total.bytes)} read so far`
          : "Counting its files"}
      </Text>
      <Text size="small" muted>
        Every file is read whole to compare it with {from}'s, so a full copy can take hours. You can leave this page: the
        status bar says when it's done.
      </Text>
    </Card>
  );
}

/** What would become of the folder's files, and each of them. */
function Answer({
  library,
  run,
  summary,
  from,
  copying,
  ticked,
  onTick,
  search,
  onSearch,
}: {
  library: MediaLibrary;
  run: FollowDryRun;
  summary: FollowDryRunSummary;
  from: string;
  copying: FilesAndBytes;
  ticked: boolean;
  onTick: (on: boolean) => void;
  search: DryRunSearch;
  onSearch: (search: DryRunSearch) => void;
}) {
  const { kept, moved, replaced, left_alone, removed_holdings: removed } = summary;
  const own = !run.new_library;
  const n = formatNumber;
  const days = library.trash_retention_days;
  const views = [
    { value: "holdings" as const, label: "Holdings to the trash", count: removed },
    { value: "trash" as const, label: own ? "Files to the trash" : "To the trash", count: replaced.files },
    { value: "copy" as const, label: "To copy", count: copying.files },
    { value: "moved" as const, label: "Moved", count: moved.files },
    { value: "left_alone" as const, label: "Left alone", count: left_alone.files },
    // Tens of thousands that nothing happens to: only when that's all there is.
    { value: "stay" as const, label: "Stay", count: copying.files + moved.files + removed === 0 ? kept.files : 0 },
  ].filter((view) => view.count > 0);
  // With nothing to do, what stays is the answer.
  const ordered = views.some((view) => view.value === "stay") ? [...views].reverse() : views;
  const view = ordered.find((v) => v.value === search.files)?.value ?? ordered[0]?.value;
  return (
    <>
      <Card>
        <Stats>
          <Stat value={n(kept.files)} label={kept.files === 1 ? "file stays as it is" : "files stay as they are"} />
          <Stat value={n(moved.files)} label="moved to their right place" />
          <Stat value={n(copying.files)} label={copying.bytes > 0 ? `to copy, ${bytes(copying.bytes)}` : "to copy"} />
          {own && <Stat value={toTrash(removed)} label={removed === 1 ? "Holding to its trash" : "Holdings to its trash"} />}
          {(!own || replaced.files > 0) && (
            <Stat value={toTrash(replaced.files)} label={own ? "files that differ, to its trash" : "to this Mirror's trash"} />
          )}
          <Stat value={n(left_alone.files)} label={own ? "not in any Holding, left alone" : `not ${from}'s, left alone`} />
        </Stats>
      </Card>

      {removed > 0 && (
        <Notice
          tone="warning"
          icon={Trash2}
          title={`${from} doesn't have ${n(removed)} of its Holdings`}
        >
          <Text>
            A Mirror only has what its source has, so {removed === 1 ? "its" : "their"} files go to this Media library's
            trash{days == null ? "" : ` and are deleted after ${count(days, "day")}`}. To keep {removed === 1 ? "it" : "them"}{" "}
            for good, discard the dry run and copy {removed === 1 ? "it" : "them"} to {from} first.
          </Text>
          <CheckboxField
            label={removed === 1 ? "Move this Holding to the trash" : `Move these ${n(removed)} Holdings to the trash`}
            checked={ticked}
            disabled={run.state === "confirming"}
            onCheckedChange={onTick}
          />
        </Notice>
      )}
      {summary.unread_files > 0 && (
        <Notice tone="warning" icon={FileWarning} title={`${count(summary.unread_files, "file")} couldn't be read`}>
          Nothing is known of {summary.unread_files === 1 ? "it, so it's" : "them, so they're"} left alone. Check that the Agent
          may read {summary.unread_files === 1 ? "it" : "them"}.
        </Notice>
      )}

      <Text size="small" muted>
        {says({ library, summary, from, copying, own })}
      </Text>

      {view && (
        <>
          <ListToolbar
            quickFilter={
              <QuickFilter
                label="Files to show"
                value={view}
                onValueChange={(files) =>
                  onSearch({ files: files as DryRunView, ...(files !== "holdings" && { q: search.q }) })
                }
                choices={ordered}
              />
            }
            search={
              view === "holdings"
                ? undefined
                : {
                    value: search.q ?? "",
                    onValueChange: (q) => onSearch({ files: view, q: q.trim() || undefined }),
                    label: "Filter files",
                    placeholder: "Filter folders and files…",
                  }
            }
            onReset={() => onSearch({ files: view })}
          />
          {view === "holdings" ? (
            <Holdings library={library} page={search.page ?? 1} onPage={(page) => onSearch({ files: view, page })} />
          ) : (
            <Files
              library={library}
              view={view}
              from={from}
              own={own}
              q={search.q}
              onReset={() => onSearch({ files: view })}
              page={search.page ?? 1}
              onPage={(page) => onSearch({ files: view, q: search.q, page })}
            />
          )}
        </>
      )}
    </>
  );
}

function toTrash(value: number) {
  return value > 0 ? <ToneText tone="warning">{formatNumber(value)}</ToneText> : formatNumber(value);
}

/** What the numbers come to, in a line. */
function says({
  library,
  summary,
  from,
  copying,
  own,
}: {
  library: MediaLibrary;
  summary: FollowDryRunSummary;
  from: string;
  copying: FilesAndBytes;
  own: boolean;
}): string {
  const { moved, replaced, left_alone } = summary;
  if (copying.files + moved.files + summary.removed_holdings === 0) {
    return `The folder already has every file in ${from}, byte for byte. It's in step as soon as you make it.`;
  }
  const speed = library.follows?.max_mbit_per_second;
  const days = library.trash_retention_days;
  return [
    speed != null &&
      copying.bytes > 0 &&
      `Copying takes ${lower(aboutTime((copying.bytes * 8) / (speed * 1_000_000)))} at ${formatNumber(speed)} Mbit/s.`,
    replaced.files > 0 &&
      `The ${replaced.files === 1 ? "file that differs" : `${formatNumber(replaced.files)} files that differ`} can be restored${
        days == null ? " from the trash" : ` for ${count(days, "day")}`
      }.`,
    left_alone.files > 0 && !own && `Files ${from} doesn't have are never touched.`,
  ]
    .filter(Boolean)
    .join(" ");
}

const lower = (words: string) => words.charAt(0).toLowerCase() + words.slice(1);

/**
 * The file the row is about. One that takes another's place is told of in two
 * lists: To the trash has the other, where it is now, and To copy the new one.
 */
const pathOf = (file: FollowDryRunFile, view: DryRunView) => (view === "trash" ? (file.from_path ?? file.path) : file.path);

/** What happens to a file, in words. */
function fate(file: FollowDryRunFile, from: string, own: boolean, view: DryRunView): string {
  if (view === "copy" && file.kind === "replaced") {
    return file.from_path
      ? `Copied from ${from}, for the one with other tags in ${file.from_path}`
      : `Copied from ${from}, in place of one that differs`;
  }
  switch (file.kind) {
    case "kept":
      return `The same as ${from}'s. Stays as it is`;
    case "moved":
      return `The same as ${from}'s. Moved from ${file.from_path ?? "another folder"}`;
    case "copied":
      return `Copied from ${from}`;
    case "replaced":
      if (file.from_path) return `The same music as ${from}'s with other tags, so it goes to the trash`;
      return `Differs from ${from}'s copy, so it goes to the trash`;
    case "left_alone":
      return own ? `Not in any Holding. Stays as it is` : `Not ${from}'s. Stays as it is`;
    case "removed":
      return `${from} doesn't have its Holding, so it goes to the trash`;
  }
}

function Files({
  library,
  view,
  from,
  own,
  q,
  onReset,
  page,
  onPage,
}: {
  library: MediaLibrary;
  view: Exclude<DryRunView, "holdings">;
  from: string;
  own: boolean;
  q: string | undefined;
  onReset: () => void;
  page: number;
  onPage: (page: number | undefined) => void;
}) {
  const [size, setSize] = useState<number>();
  const pageSize = useRowsPerPage(size);
  const list = useQuery({
    ...listFollowDryRunFilesOptions({
      path: { id: library.id },
      query: { kind: kinds[view], q, limit: pageSize, offset: (page - 1) * pageSize },
    }),
    placeholderData: keepPreviousData,
  });
  const rows = list.data?.files ?? [];
  const columns: ListColumn<FollowDryRunFile>[] = [
    {
      id: "file",
      header: "File",
      phone: "title",
      cell: (file) => (
        <TextCell mono detail={fate(file, from, own, view)}>
          {pathOf(file, view)}
        </TextCell>
      ),
    },
    {
      id: "size",
      header: "Size",
      width: "fit",
      align: "end",
      phone: "status",
      cell: (file) => <NumberCell value={bytes(view === "trash" ? (file.replaces_size ?? file.size) : file.size)} />,
    },
  ];
  return (
    <>
      <ListView<FollowDryRunFile>
        label="Files"
        columns={columns}
        rows={rows}
        getRowId={(file) => `${file.kind}:${file.path}`}
        getRowLabel={(file) => pathOf(file, view)}
        loading={list.isPending}
        busy={list.isPlaceholderData}
        error={list.isError ? loadError("its files", list.error, () => void list.refetch()) : undefined}
        empty={q ? <NoneMatch what="files" onReset={onReset} /> : undefined}
      />
      {rows.length > 0 && (
        <Paging page={page} total={list.data?.total ?? 0} limit={pageSize} onPage={onPage} onPageSize={setSize} noun="Files" />
      )}
    </>
  );
}

function Holdings({
  library,
  page,
  onPage,
}: {
  library: MediaLibrary;
  page: number;
  onPage: (page: number | undefined) => void;
}) {
  const phone = useIsPhone();
  const [size, setSize] = useState<number>();
  const pageSize = useRowsPerPage(size);
  const list = useQuery({
    ...listFollowDryRunHoldingsOptions({ path: { id: library.id }, query: { limit: pageSize, offset: (page - 1) * pageSize } }),
    placeholderData: keepPreviousData,
  });
  const rows = list.data?.removals ?? [];
  const files = (holding: Removal) => count(holding.files, "file");
  const columns: ListColumn<Removal>[] = [
    {
      id: "title",
      header: "Title",
      phone: "title",
      cell: (holding) => <TextCell detail={holding.artist_credit?.display}>{holding.title.display.value}</TextCell>,
    },
    {
      id: "files",
      header: "Files",
      width: "fit",
      phone: "status",
      cell: (holding) =>
        phone ? files(holding) : <TextCell detail={bytes(holding.bytes)}>{files(holding)}</TextCell>,
    },
  ];
  return (
    <>
      <ListView<Removal>
        label="Holdings"
        columns={columns}
        rows={rows}
        getRowId={(holding) => String(holding.holding_id ?? holding.folder)}
        getRowLabel={(holding) => holding.title.display.value}
        loading={list.isPending}
        busy={list.isPlaceholderData}
        error={list.isError ? loadError("its Holdings", list.error, () => void list.refetch()) : undefined}
      />
      {rows.length > 0 && (
        <Paging page={page} total={list.data?.total ?? 0} limit={pageSize} onPage={onPage} onPageSize={setSize} noun="Holdings" />
      )}
    </>
  );
}
