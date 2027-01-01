// A bulk job's items (#524, #520; design: "Bulk · a rename's dry run"): a
// page at a time, over `GET /api/bulk-jobs/{id}/items`. A rename, copy or
// move shows each Holding's folder now and after, how many of its files move
// and how many files it leaves behind; fix tags, ReplayGain and verify the
// files each job writes and those it leaves out. A row opens to all of it
// (`GET …/items/{position}`), and after the job, the folders it kept. The
// server filters them by folder and sorts them (#1233).

import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import {
  Change,
  EmptyState,
  EmptyValue,
  Grid,
  type ListColumn,
  type ListFilter,
  type ListSort,
  ListToolbar,
  ListView,
  NumberCell,
  PageFooter,
  Pager,
  QuickFilter,
  Row,
  type RowActions,
  Stack,
  StatusCell,
  type StatusTone,
  Subheading,
  Text,
  TextCell,
  ToneText,
  useIsPhone,
  useRowsPerPage,
} from "kumimono";
import { FolderOpen } from "lucide-react";
import type { ReactNode } from "react";

import type { BulkItem, BulkJob, Fate, JobState, ListBulkJobItemsData, TransferState } from "@/client";
import { getBulkJobItemOptions, listBulkJobItemsOptions } from "@/client/@tanstack/react-query.gen";
import { kitSorts, loadError, NoneMatch, sortId, sortOf } from "@/components/browse/list-parts";
import { effectiveSort, type SortOptions } from "@/components/browse/sort";
import { CopyingState, type Restore, restoreColumns, RestoreDetail } from "@/components/bulk/restore";
import { movesFolders, n } from "@/components/bulk/text";
import { useAgents, useMediaLibraries } from "@/components/jobs/hooks";
import { type State, StateCell, states, stopped } from "@/components/jobs/states";
import { useCapability } from "@/lib/capabilities";

export type ItemView = "all" | "left" | "skipped" | "failed" | "refused" | "kept";

/** The list's text and sort, as the page's URL has them. */
export type ItemList = Pick<Query, "q" | "sort" | "order">;

type Query = NonNullable<ListBulkJobItemsData["query"]>;
type BulkItemSort = NonNullable<Query["sort"]>;

export const itemSorts: SortOptions<BulkItemSort> = {
  options: [
    { sort: "position", order: "asc", label: "In the Bulk job's order" },
    { sort: "folder", order: "asc", label: "Folder, A–Z" },
    { sort: "folder", order: "desc", label: "Folder, Z–A" },
    { sort: "files", order: "desc", label: "Files, most first" },
    { sort: "files", order: "asc", label: "Files, fewest first" },
    { sort: "other_files", order: "desc", label: "Other files, most first" },
    { sort: "other_files", order: "asc", label: "Other files, fewest first" },
    // Being planned, queued, running, done, skipped, stopped, refused, failed.
    { sort: "state", order: "desc", label: "State, failed first" },
    { sort: "state", order: "asc", label: "State, failed last" },
  ],
  initial: { sort: "position", order: "asc" },
};

const queries: Record<ItemView, Query> = {
  all: {},
  left: { left_behind: true },
  skipped: { state: ["skipped"] },
  failed: { failed: true },
  refused: { state: ["refused"] },
  kept: { left_behind: true, state: ["job", "transfer"] },
};

function files(count: number): string {
  return `${n(count)} ${count === 1 ? "file" : "files"}`;
}

/** Whether its items are past their dry run. */
function hasRun(job: BulkJob): boolean {
  return job.state !== "surveying" && job.state !== "planned";
}

/** The views a bulk job offers in its state, with their counts where known. */
function useItemViews(job: BulkJob): { value: ItemView; label: string; count?: number }[] {
  const c = job.counts;
  // A restore leaves nothing behind.
  const moving = movesFolders(job.action) && job.action !== "restore";
  const ran = hasRun(job);
  const left = useQuery({
    ...listBulkJobItemsOptions({ path: { id: job.id }, query: { ...queries.left, limit: 1 } }),
    enabled: moving && !ran,
  }).data?.total;
  const kept = useQuery({
    ...listBulkJobItemsOptions({ path: { id: job.id }, query: { ...queries.kept, limit: 1 } }),
    enabled: moving && ran,
  }).data?.total;
  const out: { value: ItemView; label: string; count?: number }[] = [{ value: "all", label: "All", count: c.holdings }];
  if (!ran) {
    if (moving && job.action !== "copy" && left !== 0) {
      const label = { leave: "Leave files behind", bring: "Bring files along", trash: "Trash files" }[job.left_behind];
      out.push({ value: "left", label, count: left });
    }
  } else {
    if (c.failed) out.push({ value: "failed", label: "Failed", count: c.failed });
    if (c.refused) out.push({ value: "refused", label: "Refused", count: c.refused });
    if (moving && kept) {
      const label = { leave: "Folders kept", bring: "Files brought along", trash: "Files trashed" }[job.left_behind];
      out.push({ value: "kept", label, count: kept });
    }
  }
  if (c.skipped) out.push({ value: "skipped", label: job.action === "restore" ? "Can't be restored" : "Skipped", count: c.skipped });
  return out;
}

export function BulkItems({
  job,
  restore,
  view,
  list: { q, sort, order },
  page,
  onView,
  onList,
  onReset,
  onPage,
}: {
  job: BulkJob;
  /** What it is of, for a restore (`useRestore`). */
  restore?: Restore;
  view: ItemView;
  list: ItemList;
  page: number;
  onView: (view: ItemView) => void;
  /** Filter or sort it, from its first page. */
  onList: (patch: ItemList) => void;
  /** Every one again, in the order they are sorted by. */
  onReset: () => void;
  onPage: (page: number | undefined) => void;
}) {
  const phone = useIsPhone();
  // Its Jobs are its library's Agent's.
  const libraries = useMediaLibraries();
  const agentId = libraries.get(job.media_library_id)?.agent_id;
  const agentOnline = useAgents().get(agentId ?? -1)?.online;
  const pageSize = useRowsPerPage();
  const views = useItemViews(job);
  const current = views.some((v) => v.value === view) ? view : "all";
  const list = useQuery({
    ...listBulkJobItemsOptions({
      path: { id: job.id },
      query: { ...queries[current], q, sort, order, limit: pageSize, offset: (page - 1) * pageSize },
    }),
    placeholderData: keepPreviousData,
  });
  const items = list.data?.items ?? [];
  // How its items ended is the quick filter, and what they left behind, once
  // they have, one of Filters: together they can be more than it takes.
  const kept = views.find((v) => v.value === "kept");
  const filters: ListFilter[] = kept
    ? [
        {
          id: "kept",
          type: "single",
          label: "Files left behind",
          options: [kept],
          value: current === "kept" ? "kept" : undefined,
          onValueChange: (value) => onView(value ? "kept" : "all"),
        },
      ]
    : [];
  const shownColumns = restore
    ? [...restoreColumns(restore, libraries.get(job.target_media_library_id ?? 0)?.name ?? "its source"), ...stateColumns(job, agentOnline)]
    : columns(job, phone, agentOnline);
  const able = useCapability("work_list_filters");
  const sorts = able ? sortsFor(job, restore) : undefined;
  const sorted = sortId(effectiveSort(itemSorts, sort, order, false));
  const onSort = (id: string) => onList(sortOf<BulkItemSort>(id));
  return (
    <>
      {(able || views.length > 1) && (
        <ListToolbar
          quickFilter={
            views.length > 1 ? (
              <QuickFilter
                label="Holdings to show"
                value={current === "kept" ? "all" : current}
                onValueChange={(value) => onView(value as ItemView)}
                choices={views.filter((v) => v.value !== "kept")}
              />
            ) : undefined
          }
          search={
            able
              ? {
                  value: q ?? "",
                  onValueChange: (text) => onList({ q: text.trim() || undefined }),
                  label: "Filter Holdings",
                  placeholder: "Filter folders…",
                }
              : undefined
          }
          filters={filters.length ? filters : undefined}
          onReset={onReset}
          sort={sorts && { sorts, value: sorted, onValueChange: onSort }}
        />
      )}
      <ListView<BulkItem>
        label="Holdings"
        columns={shownColumns}
        sorts={sorts}
        sort={sorted}
        onSortChange={onSort}
        rows={items}
        getRowId={(item) => String(item.position)}
        getRowLabel={(item) => item.folder}
        actions={hasRun(job) ? logAction : undefined}
        details={(item) =>
          restore ? <RestoreDetail job={job} item={item} repairs={restore.repairs} /> : <ItemDetail job={job} item={item} />
        }
        loading={list.isPending}
        busy={list.isPlaceholderData}
        error={list.isError ? loadError("its Holdings", list.error, () => void list.refetch()) : undefined}
        empty={
          list.isPlaceholderData ? undefined : current === "all" && !q ? (
            <EmptyState icon={FolderOpen} title="No Holdings yet">
              Its Holdings show here once they are being planned.
            </EmptyState>
          ) : (
            <NoneMatch what="Holdings" onReset={onReset} />
          )
        }
      />
      {items.length > 0 && (
        <PageFooter>
          <Pager
            page={page}
            pageSize={pageSize}
            total={list.data?.total ?? 0}
            noun="Holdings"
            onPageChange={(to) => onPage(to > 1 ? to : undefined)}
          />
        </PageFooter>
      )}
    </>
  );
}

/** Its sorts: those whose column it has, by what the columns are called. */
function sortsFor(job: BulkJob, restore: Restore | undefined): ListSort[] {
  const moving = movesFolders(job.action);
  const without = new Set<BulkItemSort>([
    ...(restore ? (["other_files"] as const) : []),
    ...(hasState(job) ? [] : (["state"] as const)),
  ]);
  const options = itemSorts.options
    .filter((option) => !without.has(option.sort))
    .map((option) => (moving ? option : { ...option, label: option.label.replace("Other files", "Left out") }));
  return kitSorts({ ...itemSorts, options }, { folder: "folder", files: "files", other_files: "others", state: "state" }, false);
}

/** Whether its Holdings show a state: not in a finished dry run, where nothing has one. */
function hasState(job: BulkJob): boolean {
  return hasRun(job) || job.state === "surveying";
}

/** Where each item is. Nothing has a state in a dry run but what is still being planned. */
function stateColumns(job: BulkJob, agentOnline: boolean | undefined): ListColumn<BulkItem>[] {
  if (!hasState(job)) return [];
  return [
    {
      id: "state",
      header: "State",
      width: "fit",
      phone: "status",
      cell: (item) => {
        if (job.action === "restore" && item.transfer_state === "copying" && item.transfer_id != null) {
          return <CopyingState id={item.transfer_id} />;
        }
        const state = stateOf(item, agentOnline);
        return state ? <StateCell state={state} /> : <EmptyValue />;
      },
    },
  ];
}

/** On phones a row is the folder, with its files and what becomes of the others beneath, and its state at the end. */
function columns(job: BulkJob, phone: boolean, agentOnline: boolean | undefined): ListColumn<BulkItem>[] {
  const moving = movesFolders(job.action);
  const count = ({ plan }: BulkItem) => (plan ? (moving ? plan.move_count : plan.file_count) : 0);
  const folder: ListColumn<BulkItem> = {
    id: "folder",
    header: "Folder",
    phone: "title",
    cell: (item) => {
      const moved = moving && item.plan && item.plan.new_folder !== item.plan.old_folder ? item.plan : undefined;
      return (
        <TextCell mono detail={reasonOf(item) ?? moved?.old_folder}>
          {moved?.new_folder ?? item.folder}
        </TextCell>
      );
    },
  };
  const states = stateColumns(job, agentOnline);
  if (phone) {
    return [
      folder,
      {
        id: "files",
        header: "Files",
        phone: "meta",
        cell: (item) => [count(item) > 0 && files(count(item)), others(job, item)].filter(Boolean).join(" · "),
      },
      ...states,
    ];
  }
  return [
    folder,
    {
      id: "files",
      header: "Files",
      width: "fit",
      align: "end",
      cell: (item) => <NumberCell value={count(item) || undefined} />,
    },
    {
      id: "others",
      header: moving ? "Other files" : "Left out",
      width: "fit",
      cell: (item) => {
        const words = others(job, item);
        if (!words) return <EmptyValue />;
        const warn = moving && item.plan?.left_behind.some((l) => l.fate !== "brought");
        return <StatusCell tone={warn ? "warning" : "neutral"}>{words}</StatusCell>;
      },
    },
    ...states,
  ];
}

/** Why it was skipped or refused. */
function reasonOf(item: BulkItem): string | undefined {
  return item.state === "skipped" || item.state === "refused" ? (item.reason ?? undefined) : undefined;
}

/** What becomes of the files in its folder that the job isn't for: "3 left behind", "2 left out". */
function others(job: BulkJob, { plan }: BulkItem): string | undefined {
  if (!plan) return undefined;
  if (movesFolders(job.action)) return plan.left_behind.length > 0 ? fates(plan) : undefined;
  return plan.skipped.length > 0 ? `${n(plan.skipped.length)} left out` : undefined;
}

/** "3 left behind", "3 brought along", "2 brought, 1 left": what becomes of the files that aren't the Holding's. */
function fates(plan: NonNullable<BulkItem["plan"]>): string {
  const by: Record<Fate, number> = { left: 0, brought: 0, trashed: 0 };
  for (const l of plan.left_behind) by[l.fate] += 1;
  const more = plan.left_behind_truncated ? "+" : "";
  const kinds = (Object.keys(by) as Fate[]).filter((f) => by[f] > 0);
  if (kinds.length === 1) {
    const f = kinds[0];
    return `${n(by[f])}${more} ${{ left: "left behind", brought: "brought along", trashed: "to trash" }[f]}`;
  }
  return kinds.map((f) => `${n(by[f])} ${{ left: "left", brought: "brought", trashed: "trashed" }[f]}`).join(", ") + more;
}

/** A path relative to its folder, when it's inside it. */
function within(path: string, folder: string | undefined): string {
  return folder && path.startsWith(`${folder}/`) ? path.slice(folder.length + 1) : path;
}

// Its Job is queued as soon as it's made, so one still planned reads the same.
const workStates: Record<JobState | TransferState, State | undefined> = {
  planned: states.queued,
  queued: states.queued,
  running: states.running,
  copying: states.copying,
  removing: states.removing,
  succeeded: states.done,
  failed: states.failed,
  // Who stopped it says which word.
  cancelled: undefined,
};

/** Where a Holding is: its planning, or once executed its Job's or Transfer's state. */
function stateOf(item: BulkItem, agentOnline: boolean | undefined): State | undefined {
  if (item.state === "surveying") return states.planning;
  if (item.state === "refused") return states.refused;
  if (item.state === "skipped") return states.skipped;
  if (item.state === "cancelled") return stopped(item.stopped_by);
  const work = item.transfer_state ?? item.job_state;
  if (!work) return undefined;
  if (work === "queued" && agentOnline === false) return states.waitingForAgent;
  return workStates[work] ?? stopped(item.stopped_by);
}

/** Its job's log, while it runs and when it wasn't done. */
function logAction(item: BulkItem): RowActions | undefined {
  const state = item.transfer_state ?? item.job_state;
  if (item.job_id == null || item.state === "refused" || item.state === "cancelled") return undefined;
  if (state !== "failed" && state !== "cancelled" && state !== "running") return undefined;
  return { action: { label: "Log", icon: "log", link: <Link to="/jobs" search={{ job: item.job_id }} /> } };
}

const fateNames: Record<Fate, string> = { left: "Left", brought: "Brought", trashed: "Trashed" };
const fateTones: Record<Fate, StatusTone> = { left: "neutral", brought: "info", trashed: "warning" };

function ItemDetail({ job, item }: { job: BulkJob; item: BulkItem }) {
  const detail = useQuery(getBulkJobItemOptions({ path: { id: job.id, position: item.position } }));
  const full = detail.data ?? item;
  const plan = full.plan;
  const reason = reasonOf(full);
  if (!plan) {
    return (
      <Text size="small" muted>
        {reason ?? (full.state === "surveying" ? "Its folder is being surveyed." : "No plan.")}
      </Text>
    );
  }
  const moving = movesFolders(job.action);
  const more = (shown: number, total: number) =>
    detail.isPending &&
    total > shown && (
      <Text size="small" muted>
        and {n(total - shown)} more…
      </Text>
    );
  return (
    <Stack>
      {reason && (
        <Text size="small" muted>
          {reason}
        </Text>
      )}
      {moving && plan.new_folder !== plan.old_folder && (
        <Text>
          <Change mono from={plan.old_folder} to={plan.new_folder} />
        </Text>
      )}
      {moving ? (
        <Grid>
          <Part title={`${files(plan.move_count)} ${job.action === "copy" ? "copied" : "move"}`}>
            {plan.moves.map((m) => (
              <Text key={m.from}>
                <Change mono from={within(m.from, plan.old_folder)} to={within(m.to, plan.new_folder)} />
              </Text>
            ))}
            {more(plan.moves.length, plan.move_count)}
          </Part>
          {full.kept.length > 0 ? (
            <Part title="Kept, because something is still in it">
              {full.kept.map((k) => (
                <Stack key={k.path} gap="title">
                  <Text mono>{k.path}</Text>
                  <Text mono muted>
                    {k.remaining.join(", ")}
                  </Text>
                  {k.note && (
                    <Text size="small" muted>
                      {k.note}
                    </Text>
                  )}
                </Stack>
              ))}
            </Part>
          ) : plan.left_behind.length > 0 ? (
            <Part title={job.action === "copy" ? "Not copied" : "Not the Holding's, in its old folder"}>
              {plan.left_behind.map((l) => (
                <Row key={l.path} align="baseline">
                  <Text mono>{within(l.path, plan.old_folder)}</Text>
                  <Text size="small" muted>
                    <ToneText tone={fateTones[l.fate]}>{fateNames[l.fate]}</ToneText>
                    {l.why && ` · ${l.why}`}
                  </Text>
                </Row>
              ))}
              {plan.left_behind_truncated && (
                <Text size="small" muted>
                  The survey listed only the first 1,000.
                </Text>
              )}
            </Part>
          ) : (
            <Text size="small" muted>
              Nothing else is in its folder.
            </Text>
          )}
        </Grid>
      ) : (
        <Grid>
          <Part title={files(plan.file_count)}>
            {plan.files.map((f) => (
              <Text key={f} mono>
                {within(f, item.folder)}
              </Text>
            ))}
            {more(plan.files.length, plan.file_count)}
          </Part>
          <Part title="Left out">
            {plan.skipped.length === 0 ? (
              <Text size="small" muted>
                None.
              </Text>
            ) : (
              plan.skipped.map((f) => (
                <Stack key={f.path} gap="title">
                  <Text mono>{within(f.path, item.folder)}</Text>
                  <Text size="small" muted>
                    {f.why}
                  </Text>
                </Stack>
              ))
            )}
          </Part>
        </Grid>
      )}
    </Stack>
  );
}

/** One of the lists a row opens to. */
function Part({ title, children }: { title: string; children: ReactNode }) {
  return (
    <Stack gap="title">
      <Subheading>{title}</Subheading>
      {children}
    </Stack>
  );
}
