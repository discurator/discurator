// A Release's Holdings ("Release · Files: Holdings and Rips"): where each
// Media library keeps its files, how they're laid out, which Rip they came
// from, what the last verify found and the jobs still working on them; and
// the rename preview for one whose paths are out of date.
//
// Every action on a Holding has one button, here: Verify files, Fix tags, Write
// ReplayGain and Remove in `HoldingActions`, Apply rename in
// `RenamePreview`. Only an Administrator may use them (#193): everyone else
// sees the Holdings without them, and a refusal shows as `main.tsx`'s toast.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import {
  Badge,
  Button,
  Card,
  Code,
  Confirm,
  Disclosure,
  ItemRow,
  ItemRows,
  ListView,
  MenuItem,
  MenuSeparator,
  MoreMenu,
  Notice,
  ProgressCell,
  RetryButton,
  Row,
  ShowAllButton,
  Skeleton,
  Stack,
  StatusCell,
  Text,
  TextCell,
  TextLink,
  toast,
  ToneText,
  useIsPhone,
} from "kumimono";
import type { ListColumn } from "kumimono";
import {
  AudioLines,
  Clock,
  Copy,
  FileCheck,
  FileMusic,
  FolderInput,
  FolderOpen,
  FolderTree,
  Tags,
  TextCursorInput,
  Trash2,
  TriangleAlert,
} from "lucide-react";
import { useState } from "react";

import type { AudioFormat, Holding, HoldingFile, MediaLibrary, Preview, Release, Rip } from "@/client";
import {
  listReleaseHoldingsOptions,
  previewMediaLibraryOptions,
  removeHoldingMutation,
  renameHoldingMutation,
  verifyHoldingMutation,
  fixHoldingTagsMutation,
  writeHoldingReplayGainMutation,
} from "@/client/@tanstack/react-query.gen";
import { VerdictStatus } from "@/components/catalogue/verdicts";
import { useAgents, useJobSummary, useMediaLibraries } from "@/components/jobs/hooks";
import { jobStatus, kindName, progressOf, stateOf } from "@/components/jobs/jobs";
import { StateCell } from "@/components/jobs/states";
import { TransferHoldingDialog } from "@/components/transfers/transfer-one";
import { isAdminOnly, useIsAdmin } from "@/lib/admin";
import { day, errorMessage, formatNumber } from "@/lib/format";

export function useReleaseHoldings(release: Release) {
  return useQuery(listReleaseHoldingsOptions({ path: { id: release.id } }));
}

/** A library's name, or a stand-in while the list loads. */
export function libraryName(library: MediaLibrary | undefined): string {
  return library?.name ?? "A Media library";
}

/** "412 MB", "1.2 GB". */
export function sizeText(bytes: number): string {
  const units = ["bytes", "KB", "MB", "GB", "TB"];
  let value = bytes;
  let unit = 0;
  while (value >= 1000 && unit < units.length - 1) {
    value /= 1000;
    unit += 1;
  }
  const digits = unit === 0 || value >= 100 ? 0 : 1;
  return `${value.toFixed(digits)} ${units[unit]}`;
}

/** The folder a path is in, or "" at the root. */
function parent(path: string): string {
  const slash = path.lastIndexOf("/");
  return slash < 0 ? "" : path.slice(0, slash);
}

/** How a Holding's track files sit under its folder. */
export function layoutText(holding: Holding): string {
  const folders = new Set(holding.files.filter((f) => f.kind === "track").map((f) => parent(f.path)));
  if (folders.size <= 1 && (folders.size === 0 || folders.has(holding.folder))) return "Single folder";
  return `${folders.size} folders`;
}

/** A track file's format, for people; files kept as they are (#500) have none. */
const audioFormatNames: Record<AudioFormat, string> = {
  flac: "FLAC",
  mp3: "MP3",
  mp4: "M4A",
  ogg_vorbis: "Ogg Vorbis",
  opus: "Opus",
};

export function filesText(holding: Holding): string {
  const tracks = holding.files.filter((f) => f.kind === "track");
  const size = sizeText(holding.files.reduce((sum, f) => sum + f.size, 0));
  const counts = new Map<string, number>();
  for (const f of tracks) {
    const name = f.audio_format ? audioFormatNames[f.audio_format] : "kept as is";
    counts.set(name, (counts.get(name) ?? 0) + 1);
  }
  if (counts.size === 1 && !counts.has("kept as is")) {
    const [name] = counts.keys();
    return `${tracks.length} ${name} file${tracks.length === 1 ? "" : "s"} · ${size}`;
  }
  const parts = [...counts].map(([name, n]) => `${n} ${name}`).join(", ");
  return `${tracks.length} Track file${tracks.length === 1 ? "" : "s"} (${parts}) · ${size}`;
}

/**
 * `rendered` (the patterns' path, named `.flac`) with the extension the
 * file at `path` has, as the server's `rename::wanted` names it (#500).
 */
function withOwnExtension(rendered: string, path: string): string {
  const stem = rendered.endsWith(".flac") ? rendered.slice(0, -".flac".length) : rendered;
  const name = path.slice(path.lastIndexOf("/") + 1);
  const dot = name.lastIndexOf(".");
  return dot > 0 && dot < name.length - 1 ? `${stem}${name.slice(dot)}` : stem;
}

function coverText(holding: Holding): string | undefined {
  const tracks = holding.files.filter((f) => f.kind === "track");
  const embedded = tracks.length > 0 && tracks.every((f) => f.embedded_cover);
  const beside = holding.files.some((f) => f.kind === "cover");
  if (embedded && beside) return "Cover embedded and beside";
  if (embedded) return "Cover embedded";
  if (beside) return "Cover beside";
  return undefined;
}

const verificationWords = {
  changed: "changed",
  audio_changed: "audio changed",
  missing: "missing",
} as const;

/** What the last verify found, if any file has been checked. */
export function verifyText(files: readonly HoldingFile[]): { text: string; warn: boolean } {
  const checked = files.filter((f) => f.verified);
  if (checked.length === 0) return { text: "Not verified yet", warn: false };
  const last = checked.reduce((at, f) => (f.verified!.at > at ? f.verified!.at : at), "");
  const counts = (["changed", "audio_changed", "missing"] as const)
    .map((v) => [v, checked.filter((f) => f.verified!.verification === v).length] as const)
    .filter(([, n]) => n > 0);
  const unchecked = files.length - checked.length;
  const parts =
    counts.length === 0
      ? [checked.length === 1 ? "intact" : `all ${checked.length} intact`]
      : counts.map(([v, n]) => `${n} ${verificationWords[v]}`);
  if (unchecked > 0) parts.push(`${unchecked} not checked`);
  return { text: `Verified ${day(last)}: ${parts.join(", ")}`, warn: counts.length > 0 };
}

export function HoldingsCard({
  holdings,
  rips,
  lost,
}: {
  holdings: ReturnType<typeof useReleaseHoldings>;
  rips: Map<number, Rip>;
  /** A library had its files, and only a Mirror has them now. */
  lost: boolean;
}) {
  const libraries = useMediaLibraries();
  const listed = holdings.data ?? [];
  const count = new Set(listed.map((h) => h.media_library_id)).size;
  return (
    <Card
      icon={FolderOpen}
      title="Holdings"
      description={count > 0 ? `${count} ${count === 1 ? "Media library" : "Media libraries"}` : undefined}
      flush={listed.length > 0}
    >
      {holdings.isPending ? (
        <>
          <Skeleton />
          <Skeleton width="2/3" />
        </>
      ) : holdings.isError ? (
        <Notice
          tone="danger"
          title="Couldn't load the Holdings"
          actions={<RetryButton onClick={() => void holdings.refetch()} />}
        >
          {errorMessage(holdings.error)}
        </Notice>
      ) : listed.length === 0 ? (
        <Text muted>
          {lost
            ? "No Media library has this Release's files now."
            : "No Media library has this Release's files yet. A Rip of one of its Discs puts them in one."}
        </Text>
      ) : (
        <ItemRows label="Holdings">
          {listed.map((holding) => (
            <HoldingRow
              key={holding.id}
              holding={holding}
              library={libraries.get(holding.media_library_id)}
              rips={rips}
            />
          ))}
        </ItemRows>
      )}
    </Card>
  );
}

/** A Holding, then a row for each job still working on its files. */
function HoldingRow({
  holding,
  library,
  rips,
}: {
  holding: Holding;
  library: MediaLibrary | undefined;
  rips: Map<number, Rip>;
}) {
  const agents = useAgents();
  const admin = useIsAdmin();
  const agent = library ? agents.get(library.agent_id) : undefined;
  const name = libraryName(library);
  const actions = useHoldingActions(holding, name);
  const from = [...new Set(holding.files.map((f) => f.rip_id).filter((id): id is number => id != null))]
    .map((id) => rips.get(id))
    .filter((rip): rip is Rip => !!rip)
    .sort((a, b) => b.ripped_at.localeCompare(a.ripped_at));
  const verify = verifyText(holding.files);
  return (
    <>
      <ItemRow
        icon={FolderOpen}
        title={`${name}${holding.number > 1 ? ` (${holding.number})` : ""}`}
        link={
          <Link
            to="."
            search={(prev) => ({ ...prev, holding: holding.id })}
            state={(prev) => ({ ...prev, holdingSheet: true })}
          />
        }
        badges={
          <>
            {holding.paths_out_of_date && (
              <Badge tone="warning" icon={TriangleAlert}>
                Paths out of date
              </Badge>
            )}
            {holding.tags_differ && (
              <Badge tone="warning" icon={TriangleAlert}>
                Tags differ
              </Badge>
            )}
            {holding.newer_rip_id != null && (
              <Badge tone="warning" icon={FileMusic}>
                A newer Rip exists
              </Badge>
            )}
          </>
        }
        description={
          agent && (
            <>
              on <Code>{agent.name}</Code>
            </>
          )
        }
        action={{
          label: "Open Media library",
          icon: FolderTree,
          link: <Link to="/media-libraries/$id" params={{ id: holding.media_library_id }} />,
        }}
        menu={admin ? actions.items : undefined}
      >
        <Stack gap="title">
          <Text mono muted>
            {holding.folder}/
          </Text>
          <Text size="small" muted numbers>
            {[layoutText(holding), filesText(holding), coverText(holding)].filter(Boolean).join(" · ")}
          </Text>
          {from.map((rip) => (
            <Row key={rip.id}>
              <Text size="small" muted>
                From Rip of {day(rip.ripped_at)}
              </Text>
              <VerdictStatus verdict={rip.verdict} />
            </Row>
          ))}
          <Text size="small">
            <ToneText tone={verify.warn ? "warning" : "neutral"}>{verify.text}</ToneText>
          </Text>
          <Followers holding={holding} />
          <HoldingFiles holding={holding} />
        </Stack>
      </ItemRow>
      {holding.pending_job_ids.map((id) => (
        <PendingJob key={id} id={id} on={name} />
      ))}
      {admin && actions.dialogs}
    </>
  );
}

/** "Its Mirrors" (#1200): each that follows this Holding's library, and whether it has the files as they are. */
function Followers({ holding }: { holding: Holding }) {
  const libraries = useMediaLibraries();
  if (holding.followers.length === 0) return null;
  return (
    <>
      <Text size="small" muted>
        Its Mirrors
      </Text>
      {holding.followers.map((follower) => (
        <StatusCell
          key={follower.media_library_id}
          tone={follower.in_step ? "success" : "neutral"}
          icon={follower.in_step ? undefined : Clock}
        >
          <TextLink link={<Link to="/media-libraries/$id" params={{ id: follower.media_library_id }} />}>
            {libraryName(libraries.get(follower.media_library_id))}
          </TextLink>
          {follower.in_step
            ? ": in step"
            : follower.files_behind > 0
              ? `: ${formatNumber(follower.files_behind)} ${follower.files_behind === 1 ? "file" : "files"} behind`
              : ": behind"}
        </StatusCell>
      ))}
    </>
  );
}

/** A job not finished yet on a Holding's files, with a link to its log: a row of a list. */
export function PendingJob({ id, on }: { id: number; /** The Holding's library, where rows of others are beside it. */ on?: string }) {
  const job = useJobSummary(id, true);
  const agents = useAgents();
  const status = job.data ? jobStatus(job.data, agents.get(job.data.agent_id)?.online) : undefined;
  const started = job.data && (job.data.started_at != null || job.data.done > 0);
  return (
    <ItemRow
      title={job.data ? kindName(job.data.kind) : `Job ${id}`}
      description={on && `On the files in ${on}`}
      status={
        job.data && status && <StateCell state={stateOf(status, job.data)} />
      }
      action={{ label: "Log", icon: "log", link: <Link to="/jobs" search={{ tab: "all", job: id }} /> }}
    >
      {started && (
        <ProgressCell value={progressOf(job.data!)}>
          {`${formatNumber(job.data!.done)} of ${formatNumber(job.data!.total)}`}
        </ProgressCell>
      )}
    </ItemRow>
  );
}

const fileVerificationTones = { changed: "warning", audio_changed: "warning", missing: "danger" } as const;

/** Each file of a Holding, behind how many there are, saying which the Agent can't write (#1095). */
export function HoldingFiles({ holding }: { holding: Holding }) {
  const below = `${holding.folder}/`;
  const count = holding.files.length;
  return (
    <Disclosure label={`${count} ${count === 1 ? "file" : "files"}`}>
      <Stack gap="title">
        {holding.files.map((file) => (
          <Row
            key={file.id}
            align="baseline"
            end={
              <Text size="small" muted numbers>
                {sizeText(file.size)}
              </Text>
            }
          >
            <Text mono>{file.path.startsWith(below) ? file.path.slice(below.length) : file.path}</Text>
            {file.kept_as_is && (
              <Text size="small" muted>
                kept as is: {file.kept_as_is}
              </Text>
            )}
            {file.verified && file.verified.verification !== "intact" && (
              <Text size="small" tone={fileVerificationTones[file.verified.verification]}>
                {verificationWords[file.verified.verification]}
              </Text>
            )}
            {file.writable === false && (
              <Text size="small" tone="warning">
                The Agent can't write it
              </Text>
            )}
          </Row>
        ))}
      </Stack>
    </Disclosure>
  );
}

/** Toast that a job was queued, with a way to its log. */
function useQueuedToast() {
  const navigate = useNavigate();
  return (message: string, jobId: number) =>
    toast.success(message, {
      action: { label: "Open log", icon: "log", onClick: () => void navigate({ to: "/jobs", search: { tab: "all", job: jobId } }) },
    });
}

/** The actions on a Holding's files, as menu items, and the dialogs two of them open. */
function useHoldingActions(holding: Holding, name: string) {
  const queued = useQueuedToast();
  const [removing, setRemoving] = useState(false);
  // Copying or moving it to another library (#522).
  const [transfer, setTransfer] = useState<"copy" | "move">();
  const library = useMediaLibraries().get(holding.media_library_id);
  // A Mirror's files are only read: everything else is done in its source.
  const mirror = !!library?.follows;
  const onError = (what: string) => (error: unknown) =>
    !isAdminOnly(error) && toast.danger(`Couldn't ${what}`, { description: errorMessage(error) });
  const verify = useMutation({
    ...verifyHoldingMutation(),
    onSuccess: ({ job_id }) => queued(`Verifying the files in ${name}`, job_id),
    onError: onError("verify the files"),
  });
  const fixTags = useMutation({
    ...fixHoldingTagsMutation(),
    onSuccess: ({ job_id }) => queued(`Fixing the tags in ${name}`, job_id),
    onError: onError("fix the tags"),
  });
  const replayGain = useMutation({
    ...writeHoldingReplayGainMutation(),
    onSuccess: ({ job_id }) => queued(`Measuring loudness in ${name}`, job_id),
    onError: onError("write ReplayGain"),
  });
  const remove = useMutation({
    ...removeHoldingMutation(),
    onSuccess: ({ job_id }) => {
      setRemoving(false);
      queued(`Moving the files in ${name} to its trash`, job_id);
    },
    onError: onError("remove the files"),
  });
  const busy = holding.pending_job_ids.length > 0;
  const hint = busy ? "Wait for its Jobs to end" : undefined;
  const path = { path: { id: holding.id } };
  const tracks = holding.files.filter((f) => f.kind === "track").length;
  const items = (
    <>
      <MenuItem
        icon={FileCheck}
        disabled={busy || holding.files.length === 0}
        detail={hint ?? "Check every file against what was written"}
        onSelect={() => verify.mutate(path)}
      >
        Verify files
      </MenuItem>
      {!mirror && (
        <>
          <MenuItem
            icon={Tags}
            disabled={busy || !holding.tags_differ}
            detail={hint ?? (holding.tags_differ ? "Write the Release's tags into each file" : "Its tags are the Release's")}
            onSelect={() => fixTags.mutate(path)}
          >
            Fix tags
          </MenuItem>
          <MenuItem
            icon={AudioLines}
            disabled={busy || tracks === 0}
            detail={hint ?? "Measure loudness, then tag each file"}
            onSelect={() => replayGain.mutate(path)}
          >
            Write ReplayGain
          </MenuItem>
        </>
      )}
      <MenuSeparator />
      <MenuItem
        icon={Copy}
        disabled={busy || !library}
        detail={hint ?? "A second Holding, by that library's patterns"}
        onSelect={() => setTransfer("copy")}
      >
        Copy to another Media library…
      </MenuItem>
      {!mirror && (
        <>
          <MenuItem
            icon={FolderInput}
            disabled={busy || !library}
            detail={hint ?? "Its files go there, the old ones to the trash"}
            onSelect={() => setTransfer("move")}
          >
            Move to another Media library…
          </MenuItem>
          <MenuSeparator />
          <MenuItem icon={Trash2} danger disabled={busy} detail={hint} onSelect={() => setRemoving(true)}>
            Remove files
          </MenuItem>
        </>
      )}
    </>
  );
  const dialogs = (
    <>
      {library && (
        <TransferHoldingDialog
          holding={holding}
          library={library}
          name={holding.folder.split("/").filter(Boolean).pop() ?? holding.folder}
          action={transfer}
          onClose={() => setTransfer(undefined)}
        />
      )}
      <Confirm
        open={removing}
        onOpenChange={setRemoving}
        title={`Remove the files in ${name}?`}
        description={`Its ${
          holding.files.length === 1 ? "file goes" : `${holding.files.length} files go`
        } to the library's trash, and the folders they leave empty are removed. Nothing is deleted until the trash is emptied, in Settings › Media libraries.`}
        action="Remove files"
        cancel="Cancel"
        danger
        busy={remove.isPending}
        onConfirm={() => remove.mutate(path)}
      />
    </>
  );
  return { items, dialogs };
}

/** The actions on a Holding's files, in a menu of their own. */
export function HoldingActions({ holding, name }: { holding: Holding; name: string }) {
  const { items, dialogs } = useHoldingActions(holding, name);
  return (
    <>
      <MoreMenu label={`Actions on the files in ${name}`}>{items}</MoreMenu>
      {dialogs}
    </>
  );
}

/** One path a rename changes. */
export type RenameMove = { from: string; to: string };

/**
 * What renaming would do, as the server works it out (`rename::wanted`):
 * each track to the path the library's patterns give its Track now,
 * anything else under the folder to the same place under the new one. A
 * Track the Release no longer has keeps its file's path. `collisions` are
 * the paths two Tracks would share, which the server refuses.
 */
export function renamePlan(
  holding: Holding,
  preview: Preview,
): { folder: RenameMove | undefined; moves: RenameMove[]; collisions: string[] } {
  const below = `${holding.folder}/`;
  const moves: RenameMove[] = [];
  const collisions = new Set<string>();
  const clashing = new Set(preview.collisions.map((p) => p.toLowerCase()));
  for (const file of holding.files) {
    let to = file.path;
    if (file.kind === "track" && file.track_id != null) {
      const rendered = preview.files.find((f) => f.track_id === file.track_id);
      if (rendered) {
        to = withOwnExtension(rendered.path, file.path);
        if (clashing.has(rendered.path.toLowerCase())) collisions.add(rendered.path);
      }
    } else if (file.path.startsWith(below)) {
      to = `${preview.folder}/${file.path.slice(below.length)}`;
    }
    if (to !== file.path) moves.push({ from: file.path, to });
  }
  return {
    folder: preview.folder === holding.folder ? undefined : { from: holding.folder, to: preview.folder },
    moves,
    collisions: [...collisions],
  };
}

const shownMoves = 8;

/** The dry run of renaming a Holding: each path now and after, then Apply rename. */
export function RenamePreview({
  release,
  holding,
  onClose,
}: {
  release: Release;
  holding: Holding;
  onClose: () => void;
}) {
  const libraries = useMediaLibraries();
  const name = libraryName(libraries.get(holding.media_library_id));
  const queued = useQueuedToast();
  const cache = useQueryClient();
  const phone = useIsPhone();
  const [all, setAll] = useState(false);
  const preview = useQuery(
    previewMediaLibraryOptions({
      path: { id: holding.media_library_id },
      query: { release_id: release.id, holding: holding.number },
    }),
  );
  const rename = useMutation({
    ...renameHoldingMutation(),
    onSuccess: ({ job_id }) => {
      queued(`Renaming the files in ${name}`, job_id);
      void cache.invalidateQueries({ queryKey: listReleaseHoldingsOptions({ path: { id: release.id } }).queryKey });
      onClose();
    },
    onError: (error) =>
      !isAdminOnly(error) && toast.danger("Couldn't rename the files", { description: errorMessage(error) }),
  });
  const plan = preview.data ? renamePlan(holding, preview.data) : undefined;
  // The folder first, in full, then each file under it.
  const below = (path: string, folder: string) => (path.startsWith(`${folder}/`) ? path.slice(folder.length + 1) : path);
  const rows = plan
    ? [
        ...(plan.folder ? [{ key: plan.folder.from, from: `${plan.folder.from}/`, to: `${plan.folder.to}/` }] : []),
        ...plan.moves.map((move) => ({
          key: move.from,
          from: below(move.from, holding.folder),
          to: below(move.to, preview.data!.folder),
        })),
      ]
    : [];
  const busy = holding.pending_job_ids.length > 0;
  const columns: ListColumn<(typeof rows)[number]>[] = [
    {
      id: "now",
      header: "Now",
      phone: "meta",
      cell: (row) => <TextCell mono>{phone ? `Now ${row.from}` : row.from}</TextCell>,
    },
    { id: "after", header: "After", phone: "title", cell: (row) => <TextCell mono>{row.to}</TextCell> },
  ];
  return (
    <Card
      icon={TextCursorInput}
      title={`Rename preview · ${name}`}
      description={["Dry run, nothing moved yet.", rows.length > 0 && summaryText(plan!)].filter(Boolean).join(" ")}
      footer={
        <Stack gap="related">
          {plan && plan.collisions.length > 0 && (
            <Notice
              tone="warning"
              title={plan.collisions.length === 1 ? "Two Tracks would share a path" : "Tracks would share paths"}
            >
              {plan.collisions.join(", ")}. Change the library's patterns or the Track titles first.
            </Notice>
          )}
          {busy && (
            <Text size="small" muted>
              Wait for its Jobs to end before you rename them.
            </Text>
          )}
          <Row
            end={
              <Row>
                <Button icon="close" onClick={onClose}>Cancel</Button>
                <Button
                  icon="check"
                  variant="primary"
                  disabled={!plan || rows.length === 0 || plan.collisions.length > 0 || busy}
                  busy={rename.isPending}
                  onClick={() => rename.mutate({ path: { id: holding.id } })}
                >
                  Apply rename
                </Button>
              </Row>
            }
          >
            <ShowAllButton total={rows.length} limit={shownMoves} open={all} onOpenChange={setAll} />
          </Row>
        </Stack>
      }
      flush={rows.length > 0}
    >
      {preview.isPending ? (
        <>
          <Skeleton />
          <Skeleton />
          <Skeleton width="2/3" />
        </>
      ) : preview.isError ? (
        <Notice
          tone="danger"
          title="Couldn't work out the new paths"
          actions={<RetryButton onClick={() => void preview.refetch()} />}
        >
          {errorMessage(preview.error)}
        </Notice>
      ) : rows.length === 0 ? (
        <Text muted>{summaryText(plan!)}</Text>
      ) : (
        <ListView
          label="Paths now and after"
          columns={columns}
          rows={all ? rows : rows.slice(0, shownMoves)}
          getRowId={(row) => row.key}
        />
      )}
    </Card>
  );
}

function summaryText(plan: ReturnType<typeof renamePlan>): string {
  const n = plan.moves.length;
  if (!plan.folder && n === 0) return "The paths already match the library's patterns.";
  const parts = [plan.folder ? "1 folder" : undefined, n > 0 ? `${n} ${n === 1 ? "file" : "files"}` : undefined];
  const what = parts.filter(Boolean).join(" and ");
  return `${what} will be renamed.${plan.collisions.length === 0 ? " No collisions." : ""}`;
}
