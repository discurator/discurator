// A Holding's Sheet over its library's Holdings list (#502; design: "Library
// · a Holding's Sheet over the list"), so working through thousands of
// albums never leaves the list. `?holding=<id>` opens it, so it has its own
// address; Back closes it. It shows what the Release page's Files tab shows
// of one Holding (`components/release/holdings.tsx`, whose pieces it reuses):
// the Rips its Media were checked against (#501), whether its tags and
// paths are the library's yet, the files the Agent can't write (#1095), its
// files and jobs, and an Administrator's actions.

import { useMutation, useQuery } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import { Button, Card, Code, ItemRow, ItemRows, Sheet, Skeleton, Stack, StatusCell, Text, TextLink, toast, ToneText } from "kumimono";
import { Disc3, DiscAlbum, FolderTree, Tags, TriangleAlert } from "lucide-react";
import { useState } from "react";

import type { Holding, HoldingListItem, HoldingRipCheck, Release } from "@/client";
import { fixHoldingTagsMutation, getHoldingOptions, getReleaseOptions } from "@/client/@tanstack/react-query.gen";
import { coverImage } from "@/components/browse/list-parts";
import { VerdictBadge } from "@/components/catalogue/verdicts";
import { CreditName, yearOf } from "@/components/catalogue/names";
import { copyLink } from "@/components/copy/open";
import { useMediaLibraries } from "@/components/jobs/hooks";
import {
  filesText,
  HoldingActions,
  HoldingFiles,
  layoutText,
  PendingJob,
  RenamePreview,
  verifyText,
} from "@/components/release/holdings";
import { ErrorAlert } from "@/components/states";
import { isAdminOnly, useIsAdmin } from "@/lib/admin";
import { errorMessage } from "@/lib/format";
import { formatsLine } from "@/lib/formats";

import { HoldingFlags } from "./holding-columns";
import { UnwritableFiles } from "./unwritable";

export function HoldingSheet({
  id,
  row: opened,
  libraryName,
  onRelease = false,
  onClose,
}: {
  /** The Holding the URL names, if any. */
  id: number | undefined;
  /** Its row on the list's page, when it is there: the Copy it is. */
  row: HoldingListItem | undefined;
  libraryName: string;
  /** It's over its Release's page, so it leads to its Media library. */
  onRelease?: boolean;
  onClose: () => void;
}) {
  const admin = useIsAdmin();
  // Kept while the Sheet closes, so it slides out with its Holding in it.
  const [shown, setShown] = useState({ id, row: opened });
  if (id != null && (id !== shown.id || (opened && opened !== shown.row))) {
    setShown({ id, row: opened ?? (id === shown.id ? shown.row : undefined) });
  }
  const row = shown.row;
  const holding = useQuery({ ...getHoldingOptions({ path: { id: shown.id ?? 0 } }), enabled: shown.id != null });
  const releaseId = holding.data?.release_id ?? row?.release_id;
  const release = useQuery({ ...getReleaseOptions({ path: { id: releaseId ?? 0 } }), enabled: releaseId != null });
  if (shown.id == null) return null;
  const h = holding.data;
  const r = release.data;
  const facts = r && [yearOf(r.date), formatsLine(r.media)].filter(Boolean).join(" · ");
  return (
    <Sheet
      open={id != null}
      onOpenChange={(open) => !open && onClose()}
      back="Holdings"
      label="Holding"
      cancel={false}
      title={r?.title.display.value ?? row?.title.display.value ?? "Holding"}
      picture={r && { image: coverImage(r.front_image), placeholder: Disc3 }}
      detail={
        r && (
          <>
            <CreditName credit={r.artist_credit} />
            {facts && ` · ${facts}`}
          </>
        )
      }
      badges={
        h && (
          <>
            {row?.verdict && <VerdictBadge verdict={row.verdict} />}
            <HoldingFlags holding={h} />
          </>
        )
      }
      actions={
        h &&
        r && (
          <>
            {onRelease ? (
              <Button
                icon={FolderTree}
                link={<Link to="/media-libraries/$id" params={{ id: h.media_library_id }} />}
              >
                Open Media library
              </Button>
            ) : (
              <Button icon={DiscAlbum} link={<Link to="/releases/$id" params={{ id: r.id }} search={{ tab: "files" }} />}>
                Open Release
              </Button>
            )}
            {admin && <HoldingActions holding={h} name={libraryName} />}
          </>
        )
      }
    >
      {holding.isError || release.isError ? (
        <ErrorAlert
          title="Couldn't load the Holding"
          onRetry={() => void (holding.isError ? holding.refetch() : release.refetch())}
        >
          {errorMessage(holding.error ?? release.error)}
        </ErrorAlert>
      ) : !h || !r ? (
        <Stack>
          <Skeleton width="2/3" />
          <Skeleton width="1/3" />
          <Skeleton />
          <Skeleton />
        </Stack>
      ) : (
        <Loaded key={h.id} holding={h} release={r} row={row} libraryName={libraryName} admin={admin} />
      )}
    </Sheet>
  );
}

function Loaded({
  holding,
  release,
  row,
  libraryName,
  admin,
}: {
  holding: Holding;
  release: Release;
  row: HoldingListItem | undefined;
  libraryName: string;
  admin: boolean;
}) {
  const [renaming, setRenaming] = useState(false);
  // A Mirror takes its names and tags from its source.
  const mirror = !!useMediaLibraries().get(holding.media_library_id)?.follows;
  return (
    <Stack>
      <Folder holding={holding} row={row} />
      <UnwritableFiles holding={holding} />
      {holding.rip_checks.length > 0 && <RipChecks checks={holding.rip_checks} release={release} />}
      {!mirror && (holding.tags_differ || holding.paths_out_of_date) && (
        <ToDo
          holding={holding}
          libraryName={libraryName}
          admin={admin}
          onRename={renaming ? undefined : () => setRenaming(true)}
        />
      )}
      {renaming && <RenamePreview release={release} holding={holding} onClose={() => setRenaming(false)} />}
      {holding.pending_job_ids.length > 0 && (
        <ItemRows label="Jobs">
          {holding.pending_job_ids.map((job) => (
            <PendingJob key={job} id={job} />
          ))}
        </ItemRows>
      )}
      <HoldingFiles holding={holding} />
    </Stack>
  );
}

/** Where its files are, what they are, and the Copy they're of. */
function Folder({ holding, row }: { holding: Holding; row: HoldingListItem | undefined }) {
  const extras = holding.files.filter((f) => f.kind === "extra").length;
  const verify = verifyText(holding.files);
  return (
    <Stack gap="title">
      <Text>
        <Code>{holding.folder}/</Code>
      </Text>
      <Text size="small" muted>
        {[layoutText(holding), filesText(holding), extras > 0 && (extras === 1 ? "1 Extra file" : `${extras} Extra files`)]
          .filter(Boolean)
          .join(" · ")}
        {" · "}
        {verify.warn ? <ToneText tone="warning">{verify.text}</ToneText> : verify.text}
      </Text>
      {row?.copy ? (
        <Text size="small">
          {row.copy.kind === "digital" ? "Digital Copy" : "Copy"} in{" "}
          <TextLink link={<Link {...copyLink(row.copy.copy_id)} />}>{row.copy.collection_name}</TextLink>
        </Text>
      ) : row?.holding_only ? (
        <Text size="small" muted>
          Holding only: no Copy is these files.
        </Text>
      ) : null}
    </Stack>
  );
}

/** What isn't yet as the library's, and, for an Administrator, the jobs that make it so. */
function ToDo({
  holding,
  libraryName,
  admin,
  onRename,
}: {
  holding: Holding;
  libraryName: string;
  admin: boolean;
  /** Shows the rename's preview. Not given while it shows. */
  onRename?: () => void;
}) {
  const navigate = useNavigate();
  const fix = useMutation({
    ...fixHoldingTagsMutation(),
    onSuccess: ({ job_id }) =>
      toast.success(`Fixing the tags in ${libraryName}`, {
        action: { label: "Open log", icon: "log", onClick: () => void navigate({ to: "/jobs", search: { tab: "all", job: job_id } }) },
      }),
    onError: (error) =>
      !isAdminOnly(error) && toast.danger("Couldn't fix the tags", { description: errorMessage(error) }),
  });
  const busy = holding.pending_job_ids.length > 0;
  return (
    <Card title={`Not yet as ${libraryName} names them`} flush>
      <ItemRows label={`Not yet as ${libraryName} names them`}>
        {holding.tags_differ && (
          <ItemRow
            icon={TriangleAlert}
            title="Tags differ"
            description={`The files keep the tags they were found with.${admin ? "" : " An Administrator can write the Release's."}`}
            detail={admin && busy && "Wait for its Jobs to end"}
            action={
              admin && !busy
                ? {
                    label: "Fix tags",
                    icon: Tags,
                    onSelect: () => !fix.isPending && fix.mutate({ path: { id: holding.id } }),
                  }
                : undefined
            }
          />
        )}
        {holding.paths_out_of_date && (
          <ItemRow
            icon={TriangleAlert}
            title="Paths out of date"
            description={`The folder and file names aren't where the library's patterns name them.${admin ? "" : " An Administrator can rename them."}`}
            action={admin && onRename ? { label: "Preview rename", icon: "show", onSelect: onRename } : undefined}
          />
        )}
      </ItemRows>
    </Card>
  );
}

/** How each Medium's files were checked against its disc (#501). */
function RipChecks({ checks, release }: { checks: HoldingRipCheck[]; release: Release }) {
  const position = new Map(release.media.map((m) => [m.id, m.position]));
  const many = release.media.length > 1;
  return (
    <Card title="Rips" description="Imported, checked from the audio" flush>
      <ItemRows label="Rips">
        {checks.map((check) => (
          <ItemRow
            key={`${check.medium_id}-${check.job_id}`}
            title={`${many ? `Medium ${position.get(check.medium_id) ?? "?"}` : "The Medium"}${check.rip_id != null ? " · Imported Rip" : ""}`}
            description={
              check.pending ? "Waiting for its Job." : [asRipped(check), check.note].filter(Boolean).join(" · ")
            }
            status={
              check.pending ? (
                <StatusCell tone="info" running>
                  Checking
                </StatusCell>
              ) : check.verdict ? (
                <VerdictBadge verdict={check.verdict} />
              ) : (
                <StatusCell tone="neutral">Not verified</StatusCell>
              )
            }
          >
            {check.log_path && <Code>{check.log_path}</Code>}
          </ItemRow>
        ))}
      </ItemRows>
    </Card>
  );
}

function asRipped(check: HoldingRipCheck): string | undefined {
  if (check.files_as_ripped === true) return "Files as ripped";
  if (check.files_as_ripped !== false) return undefined;
  return check.log_path ? "Files differ from the log" : "No log: checked from the audio alone";
}
