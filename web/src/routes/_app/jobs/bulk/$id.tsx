// A bulk job (#524, #520; design: "Bulk · a rename's dry run", "Bulk ·
// running", "Bulk · finished"), under Jobs › Bulk jobs: one page that is its
// dry run, its progress and its result. Planned, its counts, the choice for
// files left behind (changing it plans the job again, since that's a new
// bulk job) and its Holdings; executed, its progress, an offline Agent, and
// what failed or was refused; finished, what's left to do, run again on
// those alone, and the folders kept. A restore from a Mirror has words and
// figures of its own (`components/bulk/restore.tsx`, #1202). An
// Administrator's.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { createFileRoute, Link, notFound, useNavigate } from "@tanstack/react-router";
import {
  Button,
  Card,
  Confirm,
  DetailPage,
  Notice,
  ObjectHeader,
  ObjectHeaderSkeleton,
  Stat,
  Stats,
  Strong,
  Text,
  TextLink,
  Time,
  toast,
  ToneText,
} from "kumimono";
import { ArchiveRestore, FlaskConical, FolderInput, Play, WifiOff } from "lucide-react";
import { type ReactNode, useState } from "react";

import type { BulkItem, BulkJob, LeftBehindChoice, ListBulkJobItemsData } from "@/client";
import { cancelBulkJob, listBulkJobItems } from "@/client";
import {
  executeBulkJobMutation,
  getBulkJobOptions,
  getBulkJobQueryKey,
  listAgentsOptions,
  listUsersOptions,
} from "@/client/@tanstack/react-query.gen";
import { AdminNotice } from "@/components/admin-notice";
import { BulkItems, type ItemList, itemSorts, type ItemView } from "@/components/bulk/items";
import { BulkProgress, BulkStateBadge } from "@/components/bulk/parts";
import {
  DeletedReleases,
  type Restore,
  RestoreCounts,
  RestoreFacts,
  restoreLabel,
  RestoreResult,
  restoreTitle,
  useRestore,
} from "@/components/bulk/restore";
import { useStartBulkJob } from "@/components/bulk/start";
import {
  actionWords,
  bulkTitle,
  executeLabel,
  holdings,
  leavesBehind,
  leftBehindNames,
  movesFolders,
  n,
  notDone,
} from "@/components/bulk/text";
import { useMediaLibraries } from "@/components/jobs/hooks";
import { usePageName } from "@/components/shell/page-slots";
import { ErrorAlert } from "@/components/states";
import { StopConfirm } from "@/components/stop-confirm";
import { useIsAdmin } from "@/lib/admin";
import { errorCode, errorMessage } from "@/lib/format";
import { stoppedWord } from "@/lib/stopped";
import { useUserNames } from "@/lib/user-names";

type BulkJobSearch = ItemList & { items?: ItemView; page?: number };
const itemViews: ItemView[] = ["all", "left", "skipped", "failed", "refused", "kept"];

export const Route = createFileRoute("/_app/jobs/bulk/$id")({
  staticData: {
    title: "Bulk job",
    parent: { title: "Bulk jobs", to: "/jobs/bulk", parent: { title: "Jobs", to: "/jobs" } },
  },
  params: {
    parse: ({ id }) => {
      if (!/^\d+$/.test(id)) throw notFound();
      return { id: Number(id) };
    },
    stringify: ({ id }) => ({ id: String(id) }),
  },
  validateSearch: (raw: Record<string, unknown>): BulkJobSearch => {
    const page = Number(raw.page);
    return {
      items: itemViews.includes(raw.items as ItemView) && raw.items !== "all" ? (raw.items as ItemView) : undefined,
      q: typeof raw.q === "string" || typeof raw.q === "number" ? String(raw.q) || undefined : undefined,
      sort: itemSorts.options.find((option) => option.sort === raw.sort)?.sort,
      order: raw.order === "asc" || raw.order === "desc" ? raw.order : undefined,
      page: Number.isInteger(page) && page > 1 ? page : undefined,
    };
  },
  component: Page,
});

function Page() {
  const { id } = Route.useParams();
  const admin = useIsAdmin();
  const job = useQuery({ ...getBulkJobOptions({ path: { id } }), enabled: admin });
  const libraries = useMediaLibraries();
  usePageName(job.data ? bulkTitle(job.data, libraries) : undefined);
  if (!admin) {
    return (
      <DetailPage>
        <AdminNotice>
          <Strong>Only an Administrator can run Bulk jobs on a Media library's Holdings.</Strong>
        </AdminNotice>
      </DetailPage>
    );
  }
  if (job.data) return <Loaded job={job.data} />;
  return (
    <DetailPage>
      {job.isPending ? (
        <ObjectHeaderSkeleton />
      ) : errorCode(job.error) === "not_found" ? (
        <ErrorAlert title="There's no such Bulk job">Its Media library may have been deleted.</ErrorAlert>
      ) : (
        <ErrorAlert title="Couldn't load the Bulk job" onRetry={() => void job.refetch()}>
          {errorMessage(job.error)}
        </ErrorAlert>
      )}
    </DetailPage>
  );
}

/** Every item's Holding, in order, that `query` matches: to plan a bulk job again. */
async function holdingIds(id: number, query: NonNullable<ListBulkJobItemsData["query"]>): Promise<number[]> {
  const out: number[] = [];
  for (let offset = 0; ; offset += 500) {
    const { data } = await listBulkJobItems({ path: { id }, query: { ...query, limit: 500, offset }, throwOnError: true });
    out.push(...data.items.map((item: BulkItem) => item.holding_id).filter((h): h is number => h != null));
    if (offset + 500 >= data.total) return out;
  }
}

function Loaded({ job }: { job: BulkJob }) {
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const cache = useQueryClient();
  const libraries = useMediaLibraries();
  const agents = useQuery(listAgentsOptions()).data ?? [];
  const users = useQuery(listUsersOptions()).data ?? [];
  const { nameOf } = useUserNames();
  const library = libraries.get(job.media_library_id);
  const target = job.target_media_library_id == null ? undefined : libraries.get(job.target_media_library_id);
  const words = actionWords(job.action);
  const c = job.counts;
  const left = notDone(job);
  const moving = movesFolders(job.action);
  const planning = job.state === "planned" || job.state === "surveying";
  const runs = job.state === "executing" || job.state === "running";
  const [stopping, setStopping] = useState(false);
  const restore = useRestore(job);
  const { start, pending: starting } = useStartBulkJob({ id: job.media_library_id });

  const refresh = () => void cache.invalidateQueries({ queryKey: getBulkJobQueryKey({ path: { id: job.id } }) });
  const execute = useMutation({
    ...executeBulkJobMutation(),
    onSuccess: refresh,
    onError: (error) => toast.danger("Couldn't start it", { description: errorMessage(error) }),
  });
  // The API cancels either: what runs or is being planned is stopped, and a
  // finished dry run is discarded.
  const dryRun = job.state === "planned";
  const end = useMutation({
    mutationFn: () => cancelBulkJob({ path: { id: job.id }, throwOnError: true }),
    onSuccess: refresh,
    onSettled: () => setStopping(false),
    onError: (error) =>
      toast.danger(dryRun ? "The dry run wasn't discarded" : "The Bulk job didn't stop", { description: errorMessage(error) }),
  });
  // Planning it again: the same Holdings with another choice, or those that
  // didn't do what was asked. A dry run replaced is discarded.
  const again = useMutation({
    mutationFn: async ({ query, leftBehind }: { query: NonNullable<ListBulkJobItemsData["query"]>[]; leftBehind: LeftBehindChoice }) => {
      const ids = [...new Set((await Promise.all(query.map((q) => holdingIds(job.id, q)))).flat())];
      if (ids.length === 0) throw new Error("None of its Holdings are left.");
      const made = await start({ action: job.action, ids, left_behind: leftBehind, target: job.target_media_library_id });
      if (job.state === "planned") await cancelBulkJob({ path: { id: job.id } });
      return made;
    },
    onError: (error) => {
      if (error instanceof Error && !("body" in error)) toast.danger("Couldn't plan it again", { description: error.message });
    },
  });

  const creator = users.find((u) => u.id === job.created_by);
  const who = creator ? nameOf(creator) : "Someone";
  const offline = [library, target]
    .map((l) => l && agents.find((a) => a.id === l.agent_id))
    .filter((a, i, all) => a && !a.online && all.indexOf(a) === i);
  const waiting = (job.state === "surveying" || runs) && offline.length > 0;

  return (
    <DetailPage>
      <ObjectHeader
        eyebrow={restore ? (planning ? "Dry run" : "Restore") : "Bulk job"}
        title={restore ? restoreTitle(job, restore, libraries) : bulkTitle(job, libraries)}
        summary={[
          <>
            {restore ? "From" : "In"}{" "}
            <TextLink link={<Link to="/media-libraries/$id" params={{ id: job.media_library_id }} />}>
              {library?.name ?? "its Media library"}
            </TextLink>
          </>,
          job.executed_at ? (
            <>
              Planned by {who}, executed <Time value={job.executed_at} display="relative" />
            </>
          ) : (
            <>
              Planned by {who} <Time value={job.created_at} display="relative" />
            </>
          ),
          !job.executed_at &&
            job.action === "rename" &&
            `by ${library?.name ?? "its Media library"}'s patterns as they are now`,
          job.state === "surveying" && !restore && "Each Holding's folder is being surveyed",
          job.state === "surveying" && "Nothing on the disk changes",
          job.state === "planned" && (restore ? "Nothing has changed yet" : `Nothing has ${moving ? "moved" : "been written"} yet`),
          job.state === "cancelled" && (
            <>
              {stoppedWord(job.stopped_by)} {job.cancelled_at && <Time value={job.cancelled_at} display="relative" />}
            </>
          ),
        ]}
        badges={<BulkStateBadge job={job} />}
        actions={
          (planning || runs) && (
            <>
              {job.state === "planned" && (
                <Button
                  variant="primary"
                  icon={restore ? ArchiveRestore : Play}
                  disabled={c.planned === 0}
                  busy={execute.isPending}
                  onClick={() => execute.mutate({ path: { id: job.id } })}
                >
                  {restore ? restoreLabel(job, restore) : executeLabel(job.action, c.planned)}
                </Button>
              )}
              {dryRun ? (
                <Button icon="close" busy={end.isPending} onClick={() => end.mutate()}>
                  Discard dry run
                </Button>
              ) : (
                <Button icon="stop" variant="danger-subtle" onClick={() => setStopping(true)}>
                  Stop Bulk job
                </Button>
              )}
            </>
          )
        }
      />

      {waiting && (
        <Notice
          tone="warning"
          icon={WifiOff}
          title={`${offline.map((a) => a!.name).join(" and ")} ${offline.length > 1 ? "are" : "is"} offline`}
        >
          {restore
            ? "Nothing is lost. The restore carries on where it stopped when it's back, and the Mirror's trash keeps these files meanwhile."
            : "Its Jobs wait, and carry on when it's back."}
        </Notice>
      )}

      {restore && <DeletedReleases job={job} restore={restore} />}
      <Counts job={job} restore={restore} />
      {restore && planning && <RestoreFacts job={job} restore={restore} />}
      {restore && <RestoreResult job={job} restore={restore} />}

      {job.state === "planned" && leavesBehind(job.action) && (
        <Notice
          role="note"
          icon={FolderInput}
          data-testid="left-behind-choice"
          actions={(["leave", "bring", "trash"] as const)
            .filter((choice) => choice !== job.left_behind)
            .map((choice) => (
              <ReplanButton
                key={choice}
                job={job}
                choice={choice}
                busy={again.isPending || starting}
                onConfirm={() => again.mutate({ query: [{}], leftBehind: choice })}
              />
            ))}
        >
          <Strong>Files left behind:</Strong> {leftBehindNames[job.left_behind]}.
        </Notice>
      )}

      {!restore && job.state === "finished" && left > 0 && (
        <Notice
          tone="warning"
          data-testid="not-done"
          title={`${holdings(left)} ${left === 1 ? "wasn't" : "weren't"} ${words.done}${
            c.failed && c.refused
              ? `: ${n(c.failed)} failed and ${n(c.refused)} ${c.refused === 1 ? "was" : "were"} refused`
              : c.failed
                ? c.failed === 1
                  ? ": its Job failed"
                  : ": their Jobs failed"
                : c.refused === 1
                  ? ": it was refused"
                  : ": they were refused"
          }`}
          actions={
            <Button
              icon="retry"
              disabled={starting}
              busy={again.isPending}
              onClick={() => again.mutate({ query: [{ failed: true }, { state: ["refused"] }], leftBehind: job.left_behind })}
            >
              {job.action === "rename" ? `Rename the ${n(left)} still out of date…` : `${words.verb} the ${n(left)} again…`}
            </Button>
          }
        >
          {job.action === "rename"
            ? `${left === 1 ? "Its paths are" : "Their paths are"} still out of date. Renaming ${left === 1 ? "it" : "them"} again carries on where a failed Job stopped, with a dry run of its own.`
            : `Running it again on ${left === 1 ? "that one" : "them"} alone starts with a dry run of its own.`}
        </Notice>
      )}

      {job.action === "rename" && job.state === "planned" && (
        <Text size="small" muted>
          Media servers (Plex, Jellyfin, Navidrome) see each renamed folder as albums removed and added, and rescan; play
          counts they keep by path may need their own care.
        </Text>
      )}

      <BulkItems
        job={job}
        restore={restore}
        view={search.items ?? "all"}
        page={search.page ?? 1}
        list={{ q: search.q, sort: search.sort, order: search.order }}
        onView={(view) =>
          void navigate({
            search: (prev) => ({ ...prev, items: view === "all" ? undefined : view, page: undefined }),
            replace: true,
          })
        }
        onList={(patch) => void navigate({ search: (prev) => ({ ...prev, ...patch, page: undefined }), replace: true })}
        onReset={() =>
          void navigate({
            search: (prev) => ({ ...prev, items: undefined, q: undefined, page: undefined }),
            replace: true,
          })
        }
        onPage={(page) => void navigate({ search: (prev) => ({ ...prev, page }) })}
      />

      <StopConfirm
        what="Bulk job"
        open={stopping}
        onOpenChange={setStopping}
        description={
          planning
            ? "Nothing on the disk has changed, and nothing will."
            : restore || job.action === "copy" || job.action === "move"
              ? `What isn't ${words.done} yet won't be, and what's done stays done.`
              : `${c.queued > 0 ? `The ${holdings(c.queued)} still queued won't be ${words.done}.` : "No Holding is still queued."} One that is running finishes, and what's done stays done.`
        }
        busy={end.isPending}
        onConfirm={() => end.mutate()}
      />
    </DetailPage>
  );
}

function ReplanButton({
  job,
  choice,
  busy,
  onConfirm,
}: {
  job: BulkJob;
  choice: LeftBehindChoice;
  busy: boolean;
  onConfirm: () => void;
}) {
  const [open, setOpen] = useState(false);
  const labels = { leave: "Leave them instead…", bring: "Bring them along instead…", trash: "Trash them instead…" };
  return (
    <>
      <Button icon={FlaskConical} disabled={busy} onClick={() => setOpen(true)}>
        {labels[choice]}
      </Button>
      <Confirm
        actionIcon="retry"
        open={open}
        onOpenChange={setOpen}
        title={`Plan it again, to ${leftBehindNames[choice].replace(/, as.*$/, "")}?`}
        description={`A new dry run of the same ${holdings(job.counts.holdings)}, with files left behind ${choice === "leave" ? "left where they are" : choice === "bring" ? "brought along as their Extra files" : "put in the library's trash"}. This one is discarded.`}
        action="Plan it again"
        cancel="Cancel"
        onConfirm={() => {
          setOpen(false);
          onConfirm();
        }}
      />
    </>
  );
}

/** What the dry run would do, or once it's executed, how far it is. */
function Counts({ job, restore }: { job: BulkJob; restore: Restore | undefined }) {
  const c = job.counts;
  const words = actionWords(job.action);
  if (job.state !== "surveying" && job.state !== "planned" && job.executed_at) {
    const notes = [
      c.refused > 0 && "Refused ones had changed since the dry run.",
      c.skipped > 0 &&
        (restore
          ? `${n(c.skipped)} couldn't be restored, as the dry run said.`
          : `${n(c.skipped)} ${c.skipped === 1 ? "was" : "were"} skipped in the dry run.`),
    ].filter(Boolean);
    return (
      <Card>
        <BulkProgress job={job} />
        {notes.length > 0 && (
          <Text size="small" muted>
            {notes.join(" ")}
          </Text>
        )}
      </Card>
    );
  }
  if (restore) return <RestoreCounts job={job} restore={restore} />;
  const warn = (value: number): ReactNode => (value > 0 ? <ToneText tone="warning">{n(value)}</ToneText> : n(value));
  return (
    <Card>
      <Stats>
        <Stat value={n(c.planned)} label={`Holdings ${words.to}`} />
        {movesFolders(job.action) && (
          <Stat value={n(c.moves)} label={job.action === "copy" ? "files to copy" : "files to move"} />
        )}
        {leavesBehind(job.action) && job.left_behind === "leave" && (
          <Stat value={warn(c.left)} label="files left behind" />
        )}
        {leavesBehind(job.action) && job.left_behind === "bring" && (
          <Stat value={n(c.brought)} label="files brought along" />
        )}
        {leavesBehind(job.action) && job.left_behind === "trash" && (
          <Stat value={warn(c.trashed)} label="files to trash" />
        )}
        <Stat value={n(c.skipped)} label="skipped: nothing to do, or a Job pending" />
        {job.state === "surveying" && <Stat value={n(c.surveying)} label="still being planned" />}
      </Stats>
    </Card>
  );
}
