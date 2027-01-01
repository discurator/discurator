// A Media library's page (#502, #79, #528), beside the column of libraries
// (`route.tsx`): its name, Agent, root and last Scan, then its tabs,
// Holdings (`$id/index.tsx`), Scan (an Administrator's: `$id/scan.tsx`) and
// History, with Start Scan and, while Found albums wait, Match all again (an
// Administrator's, #1093), and Settings. Someone who isn't an
// Administrator gets one notice and no Scan tab: Scans and their review are an
// Administrator's.
//
// A Mirror's (#1200) opens on a tab of its own, how it's kept in step, and
// has no Scan: its source has the music. Its Restore tab (#1202) is an
// Administrator's. The source's page has "Its Mirrors"
// above the tabs, and Mirror it… in its More menu. Once a Mirror has taken
// over (#1203), its page says so, and its old source's what can become of
// that.

import { useQuery } from "@tanstack/react-query";
import { createFileRoute, Link, notFound, Outlet } from "@tanstack/react-router";
import {
  Button,
  Code,
  LinkTab,
  LinkTabs,
  MenuItem,
  MoreMenu,
  ObjectHeader,
  ObjectHeaderSkeleton,
  Stack,
  Strong,
  Text,
  TextLink,
} from "kumimono";
import { ArrowUpToLine, FolderSync, ScanSearch, Settings } from "lucide-react";
import { useState } from "react";

import type { MediaLibrary } from "@/client";
import {
  getMediaLibraryOptions,
  listAgentsOptions,
  listFoundAlbumsOptions,
  listMediaLibraryRestorableOptions,
} from "@/client/@tanstack/react-query.gen";
import { AdminNotice } from "@/components/admin-notice";
import { useAgents, useMediaLibraries } from "@/components/jobs/hooks";
import { ItsMirrors } from "@/components/media-libraries/its-mirrors";
import { AgentPresence, LastScan, RootBadge } from "@/components/media-libraries/library";
import { MatchAllAgainDialog } from "@/components/media-libraries/match-again";
import { MirrorTabSkeleton } from "@/components/media-libraries/mirror-tab";
import { VerifyNow } from "@/components/media-libraries/mirror-verify";
import {
  count,
  isMirror,
  type Mirror,
  StandingBadge,
  standings,
  tooOldForMirrors,
} from "@/components/media-libraries/mirrors";
import { scheduledLines } from "@/components/media-libraries/schedules";
import { StartScanDialog } from "@/components/media-libraries/start-scan";
import { TakenOver, TookOver } from "@/components/media-libraries/taken-over";
import { usePageName } from "@/components/shell/page-slots";
import { ErrorAlert, RowsSkeleton } from "@/components/states";
import { useIsAdmin } from "@/lib/admin";
import { bytes, errorCode, errorMessage } from "@/lib/format";

export const Route = createFileRoute("/_app/media-libraries/$id")({
  staticData: { title: "Media library", parent: { title: "Media libraries", to: "/media-libraries" } },
  params: {
    parse: ({ id }) => {
      if (!/^\d+$/.test(id)) throw notFound();
      return { id: Number(id) };
    },
    stringify: ({ id }) => ({ id: String(id) }),
  },
  component: Layout,
});

function Layout() {
  const { id } = Route.useParams();
  const library = useQuery(getMediaLibraryOptions({ path: { id } }));
  usePageName(library.data?.name);
  // The list says what it is before the library itself is here.
  const libraries = useMediaLibraries();
  const listed = libraries.get(id);
  if (library.isPending && isMirror(listed)) {
    return (
      <>
        <ObjectHeaderSkeleton />
        <MirrorTabSkeleton from={libraries.get(listed.follows.source_media_library_id)?.name} />
      </>
    );
  }
  if (library.isPending) {
    return (
      <>
        <ObjectHeaderSkeleton />
        <RowsSkeleton rows={6} />
      </>
    );
  }
  if (library.isError) {
    return errorCode(library.error) === "not_found" ? (
      <ErrorAlert title="There's no such Media library">It may have been deleted.</ErrorAlert>
    ) : (
      <ErrorAlert title="Couldn't load the Media library" onRetry={() => void library.refetch()}>
        {errorMessage(library.error)}
      </ErrorAlert>
    );
  }
  return isMirror(library.data) ? <LoadedMirror mirror={library.data} /> : <Loaded library={library.data} />;
}

function LoadedMirror({ mirror }: { mirror: Mirror }) {
  const admin = useIsAdmin();
  const libraries = useMediaLibraries();
  const agents = useAgents();
  const agent = agents.get(mirror.agent_id);
  const sourceId = mirror.follows.source_media_library_id;
  const params = { id: mirror.id };
  const restorable = useQuery({
    ...listMediaLibraryRestorableOptions({ path: params, query: { limit: 1 } }),
    enabled: admin,
  }).data?.total;
  return (
    <>
      <ObjectHeader
        eyebrow="Mirror"
        title={mirror.name}
        badges={
          <>
            <StandingBadge standing={standings(libraries, agents)(mirror)} />
            {!mirror.root_allowed && <RootBadge library={mirror} />}
          </>
        }
        summary={[
          <>
            Mirror of{" "}
            <TextLink link={<Link to="/media-libraries/$id" params={{ id: sourceId }} />}>
              {libraries.get(sourceId)?.name ?? "…"}
            </TextLink>
          </>,
          <AgentPresence agent={agent} />,
          <Code>{mirror.root_path}</Code>,
          mirror.holding_count === 0 ? "No Holdings yet" : count(mirror.holding_count, "Holding"),
          mirror.holdings_size > 0 && bytes(mirror.holdings_size),
        ]}
        actions={
          <>
            {admin && !tooOldForMirrors(agent) && mirror.follows.held_back !== "dry_run" && <VerifyNow mirror={mirror} />}
            <Button icon={Settings} link={<Link to="/settings/media-libraries/$id" params={{ id: String(mirror.id) }} />}>
              Settings
            </Button>
            {admin && mirror.follows.held_back !== "dry_run" && (
              <MoreMenu label={`More actions on ${mirror.name}`}>
                <MenuItem
                  icon={ArrowUpToLine}
                  detail={`When ${libraries.get(sourceId)?.name ?? "its source"} is lost, this becomes the library`}
                  link={<Link to="/media-libraries/$id/take-over" params={{ id: String(mirror.id) }} />}
                >
                  Take over…
                </MenuItem>
              </MoreMenu>
            )}
          </>
        }
      />

      {!admin && (
        <AdminNotice>
          <Strong>Only an Administrator can verify this Mirror, restore from it or answer when it pauses.</Strong>
        </AdminNotice>
      )}

      <LinkTabs label={mirror.name}>
        <LinkTab
          link={<Link to="/media-libraries/$id" params={params} activeOptions={{ exact: true, includeSearch: false }} />}
        >
          Mirror
        </LinkTab>
        <LinkTab
          count={mirror.holding_count}
          link={<Link to="/media-libraries/$id/holdings" params={params} activeOptions={{ includeSearch: false }} />}
        >
          Holdings
        </LinkTab>
        {admin && (
          <LinkTab
            count={restorable || undefined}
            countLabel="to restore"
            link={<Link to="/media-libraries/$id/restore" params={params} activeOptions={{ includeSearch: false }} />}
          >
            Restore
          </LinkTab>
        )}
        <LinkTab
          link={<Link to="/media-libraries/$id/history" params={params} activeOptions={{ includeSearch: false }} />}
        >
          History
        </LinkTab>
      </LinkTabs>

      <Outlet />
    </>
  );
}

function Loaded({ library }: { library: MediaLibrary }) {
  const admin = useIsAdmin();
  const agents = useQuery(listAgentsOptions());
  const agent = agents.data?.find((a) => a.id === library.agent_id);
  const [starting, setStarting] = useState(false);
  const [matchingAll, setMatchingAll] = useState(false);
  // Found albums waiting for review: the Scan tab's count, and Match all again's.
  const waiting = useQuery({
    ...listFoundAlbumsOptions({ path: { id: library.id }, query: { state: "pending", limit: 1 } }),
    enabled: admin,
  }).data?.total;
  const scanning = library.last_scan?.state === "running";
  const scheduled = scheduledLines(library);
  // Another library is in its place (#1203): a Scan is for when its disk is there after all.
  const replaced = library.taken_over_by != null;
  return (
    <>
      <ObjectHeader
        eyebrow="Media library"
        title={library.name}
        badges={!library.root_allowed && <RootBadge library={library} />}
        summary={[
          <AgentPresence agent={agent} />,
          <Code>{library.root_path}</Code>,
          <LastScan library={library} prefix="Last Scan " />,
        ]}
        actions={
          <>
            {admin && (!replaced || agent?.online) && (
              <Button
                variant={replaced ? "outline" : "primary"}
                icon={ScanSearch}
                onClick={() => setStarting(true)}
                disabledReason={scanning ? "A Scan of this Media library is running" : undefined}
              >
                Start Scan
              </Button>
            )}
            {/* The Scan tab's, here while the Kit has no place for a tab's actions. */}
            {admin && !!waiting && (
              <Button icon="retry" onClick={() => setMatchingAll(true)}>
                Match all again
              </Button>
            )}
            <Button
              icon={Settings}
              link={<Link to="/settings/media-libraries/$id" params={{ id: String(library.id) }} />}
            >
              Settings
            </Button>
            {admin && !replaced && (
              <MoreMenu label={`More actions on ${library.name}`}>
                <MenuItem
                  icon={FolderSync}
                  detail="A copy on another disk, which keeps itself in step"
                  link={<Link to="/settings/media-libraries/new" search={{ mirror_of: library.id }} />}
                >
                  Mirror it…
                </MenuItem>
              </MoreMenu>
            )}
          </>
        }
      />
      {scheduled.length > 0 && (
        <Stack gap="title">
          {scheduled.map((line) => (
            <Text key={line} size="small" muted>
              {line}
            </Text>
          ))}
        </Stack>
      )}

      {!admin && (
        <AdminNotice>
          <Strong>Only an Administrator can scan this Media library or run Jobs on its files.</Strong>
        </AdminNotice>
      )}

      <TakenOver library={library} agent={agent} />
      <TookOver library={library} />
      <ItsMirrors library={library} />

      <Tabs library={library} admin={admin} waiting={waiting} />

      <Outlet />

      {admin && <StartScanDialog library={library} open={starting} onOpenChange={setStarting} />}
      {admin && (
        <MatchAllAgainDialog
          libraryId={library.id}
          count={waiting ?? 0}
          open={matchingAll}
          onOpenChange={setMatchingAll}
        />
      )}
    </>
  );
}

/** Holdings, Scan (an Administrator's) and History, as links: each tab is a route with its own URL state. */
function Tabs({ library, admin, waiting }: { library: MediaLibrary; admin: boolean; waiting: number | undefined }) {
  const params = { id: library.id };
  return (
    <LinkTabs label={library.name}>
      <LinkTab
        count={library.holding_count}
        link={
          <Link to="/media-libraries/$id" params={params} activeOptions={{ exact: true, includeSearch: false }} />
        }
      >
        Holdings
      </LinkTab>
      {admin && (
        <LinkTab
          running={library.last_scan?.state === "running"}
          count={waiting || undefined}
          countTone="warning"
          countLabel="to review"
          link={<Link to="/media-libraries/$id/scan" params={params} activeOptions={{ includeSearch: false }} />}
        >
          Scan
        </LinkTab>
      )}
      <LinkTab
        link={<Link to="/media-libraries/$id/history" params={params} activeOptions={{ includeSearch: false }} />}
      >
        History
      </LinkTab>
    </LinkTabs>
  );
}
