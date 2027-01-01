// "Its Mirrors" on a source library's page (#1200; design: "The source's
// page"), above the tabs: each Mirror, where it is and how it stands. When
// the library has lost so much at once that they paused (#1201), a notice
// over them says what to do about it here; and so when files of it were found
// damaged or missing that a Mirror has intact (#1202).

import { useQueries } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { Button, Card, Code, ItemRow, ItemRows, Notice } from "kumimono";
import { ArchiveRestore, FolderSync } from "lucide-react";

import type { MediaLibrary } from "@/client";
import { listMediaLibraryRestorableOptions } from "@/client/@tanstack/react-query.gen";
import { useAgents, useMediaLibraries } from "@/components/jobs/hooks";
import { count, isMirror, type Mirror, StandingLine, standings } from "@/components/media-libraries/mirrors";
import { nameList, useIsAdmin } from "@/lib/admin";
import { formatNumber } from "@/lib/format";

export function ItsMirrors({ library }: { library: MediaLibrary }) {
  const libraries = useMediaLibraries();
  const agents = useAgents();
  const mirrors = library.followed_by.map((id) => libraries.get(id)).filter(isMirror);
  if (mirrors.length === 0) return null;
  const standing = standings(libraries, agents);
  return (
    <>
      <WentMissing mirrors={mirrors} />
      <Damaged library={library} mirrors={mirrors} />
      <Card icon={FolderSync} title="Its Mirrors" flush>
      <ItemRows label="Its Mirrors">
        {mirrors.map((mirror) => {
          const stands = standing(mirror);
          return (
            <ItemRow
              key={mirror.id}
              title={mirror.name}
              description={
                <>
                  on <Code>{agents.get(mirror.agent_id)?.name ?? "…"}</Code>
                  {mirror.follows.same_agent && ", the same machine"}
                </>
              }
              // Each Mirror asks for its own answer, on its own page.
              status={
                <StandingLine standing={stands}>
                  {mirror.follows.state === "paused" ? stands.badge : stands.line}
                </StandingLine>
              }
              link={<Link to="/media-libraries/$id" params={{ id: mirror.id }} />}
            />
          );
        })}
      </ItemRows>
    </Card>
    </>
  );
}

/** Its Mirrors paused, since so much of it went at once: often a disk that isn't mounted. */
function WentMissing({ mirrors }: { mirrors: Mirror[] }) {
  const paused = mirrors.filter((mirror) => mirror.follows.state === "paused");
  // Each counts for itself; the one that would lose the most says it best.
  const most = paused.sort((a, b) => lost(b) - lost(a))[0];
  if (!most) return null;
  return (
    <Notice
      tone="warning"
      title={`${count(lost(most), "Holding")} went missing at once`}
      actions={
        <Button icon="show" link={<Link to="/media-libraries/$id/removals" params={{ id: String(most.id) }} />}>
          See which
        </Button>
      }
    >
      {paused.length < mirrors.length || mirrors.length === 1
        ? `${nameList(paused.map((mirror) => mirror.name))} ${paused.length === 1 ? "is paused and still has" : "are paused and still have"} them all.`
        : "Its Mirrors are paused and still have them all."}{" "}
      If the disk isn't mounted, mount it and scan again.
    </Notice>
  );
}

const lost = (mirror: Mirror) => mirror.follows.removals?.holdings ?? 0;

/** How many of its Holdings with damaged files are looked at to count those files. */
const LOOKED_AT = 200;

/**
 * Files of it that a verify or a Scan found damaged or missing, and the Mirror
 * that has the most of them intact. One that looks edited isn't counted: it's
 * restored only when someone picks it.
 */
function Damaged({ library, mirrors }: { library: MediaLibrary; mirrors: Mirror[] }) {
  const admin = useIsAdmin();
  const lists = useQueries({
    queries: mirrors.map((mirror) =>
      listMediaLibraryRestorableOptions({ path: { id: mirror.id }, query: { kind: ["damaged"], limit: LOOKED_AT } }),
    ),
  });
  const found = mirrors.map((mirror, i) => {
    const list = lists[i].data;
    const files = (list?.restorable ?? [])
      // Those being restored are taken care of.
      .filter((item) => item.transfer_id == null || item.transfer_state === "failed")
      .flatMap((item) => item.damaged_files)
      .filter((file) => !file.only_by_name);
    return { mirror, files, intact: files.filter((file) => !file.why_not).length, more: (list?.total ?? 0) > LOOKED_AT };
  });
  const best = found.sort((a, b) => b.intact - a.intact)[0];
  if (!best || best.intact === 0) return null;
  const { mirror, files, intact } = best;
  const missing = files.filter((file) => file.found === "missing").length;
  const damaged = files.length - missing;
  const what = [
    damaged > 0 && `${count(damaged, "file")} damaged`,
    missing > 0 && `${damaged > 0 ? formatNumber(missing) : count(missing, "file")} missing`,
  ]
    .filter(Boolean)
    .join(" and ");
  const all = intact < files.length ? `${formatNumber(intact)} of them` : files.length === 1 ? "it" : files.length === 2 ? "both" : `all ${formatNumber(files.length)}`;
  return (
    <Notice
      tone="warning"
      title={best.more ? `More than ${what} in ${library.name}` : `${what} in ${library.name}`}
      actions={
        admin && (
          <Button icon={ArchiveRestore} link={<Link to="/media-libraries/$id/restore" params={{ id: mirror.id }} search={{ view: "damaged" }} />}>
            {files.length === 1 ? "Restore it…" : "Restore them…"}
          </Button>
        )
      }
    >
      {`Its last verify or Scan found ${files.length === 1 ? "it" : "them"} so. ${mirror.name} has ${best.more ? "most of them" : all} intact. `}
      {admin
        ? "You see what is replaced before anything changes."
        : `An Administrator can restore ${files.length === 1 ? "it" : "them"}.`}
    </Notice>
  );
}
