// Media libraries (#502, #528; design: "Media libraries · pick a library from
// the column"): the libraries in a column, as Locations has its tree, beside
// the picked one (`$id.tsx`). Under 1024px each is a page of its own, and a
// library's has the list as its back link. The list has every library's
// totals and, for an Administrator, New Media library. Setting a library up
// stays in Settings › Media libraries.

import { useQuery } from "@tanstack/react-query";
import { createFileRoute, Link, Outlet, useMatchRoute } from "@tanstack/react-router";
import { Button, ListPage, PickerLayout, Stack, SummaryLine as Line, Text, TextLink, useIsPhone } from "kumimono";
import { FolderTree, Plus } from "lucide-react";

import { listAgentsOptions, listMediaLibrariesOptions } from "@/client/@tanstack/react-query.gen";
import { LibraryColumn } from "@/components/media-libraries/library-column";
import { useWaitingAlbums } from "@/components/media-libraries/library";
import { isMirror } from "@/components/media-libraries/mirrors";
import { PageActions, PagePrimary } from "@/components/shell/page-slots";
import { SummaryLine } from "@/components/shell/summary-line";
import { EmptyState, ErrorAlert, RowsSkeleton } from "@/components/states";
import { useAdminNames, useIsAdmin } from "@/lib/admin";
import { bytes, errorMessage, formatNumber } from "@/lib/format";

export const Route = createFileRoute("/_app/media-libraries")({
  staticData: { title: "Media libraries" },
  component: Layout,
});

function n(value: number): string {
  return formatNumber(value);
}

function Layout() {
  const libraries = useQuery(listMediaLibrariesOptions());
  const agents = useQuery(listAgentsOptions());
  const admin = useIsAdmin();
  const phone = useIsPhone();
  const admins = useAdminNames();
  const matchRoute = useMatchRoute();
  // Nothing picked: the list is the page.
  const atList = !!matchRoute({ to: "/media-libraries", fuzzy: false });
  const waiting = useWaitingAlbums(libraries.data?.filter((library) => !isMirror(library)), admin);
  const byAgent = new Map(agents.data?.map((agent) => [agent.id, agent]));
  const list = libraries.data ?? [];
  // A Mirror's Holdings are its source's once more.
  const own = list.filter((library) => !isMirror(library));
  const holdings = own.reduce((sum, l) => sum + l.holding_count, 0);
  const size = own.reduce((sum, l) => sum + l.holdings_size, 0);
  const toReview = [...waiting.values()].reduce((sum, count) => sum + count, 0);
  const totals = [
    `${n(list.length)} ${list.length === 1 ? "Media library" : "Media libraries"}`,
    `${n(holdings)} ${holdings === 1 ? "Holding" : "Holdings"}`,
    bytes(size),
    admin && toReview > 0 && `${n(toReview)} Found ${toReview === 1 ? "album" : "albums"} to review`,
  ];

  if (libraries.isError) {
    return (
      <ErrorAlert title="Couldn't load the Media libraries" onRetry={() => void libraries.refetch()}>
        {errorMessage(libraries.error)}
      </ErrorAlert>
    );
  }
  if (libraries.isSuccess && list.length === 0) {
    return (
      <EmptyState
        icon={FolderTree}
        title="No Media libraries yet"
        actions={
          admin && (
            <Button variant="primary" icon={Plus} link={<Link to="/settings/media-libraries/new" />}>
              New Media library
            </Button>
          )
        }
      >
        A Media library is a folder on an Agent's machine where Rips go, or one that already holds music to scan.
        {!admin && (admins ? ` An Administrator makes them: ${admins}.` : " An Administrator makes them.")}
      </EmptyState>
    );
  }
  return (
    <ListPage>
      {atList && libraries.isSuccess && (
        <>
          {admin && <PagePrimary label="New Media library" icon={Plus} link={<Link to="/settings/media-libraries/new" />} />}
          <SummaryLine phones items={totals} />
        </>
      )}
      {/* A library's own page has Start Scan as its primary. */}
      {!atList && admin && !phone && (
        <PageActions>
          <Button icon={Plus} link={<Link to="/settings/media-libraries/new" />}>
            New Media library
          </Button>
        </PageActions>
      )}
      <PickerLayout
        label="Media libraries"
        picker={
          libraries.isPending ? (
            <RowsSkeleton rows={3} />
          ) : (
            <>
              <LibraryColumn libraries={list} agents={byAgent} waiting={waiting} />
              <Stack gap="related">
                {/* A library's own header has no room for it. */}
                {!atList && <Line parts={totals} />}
                <Text size="small" muted>
                  Each library's folder, naming patterns, Excluded paths and trash are set up in{" "}
                  <TextLink link={<Link to="/settings/media-libraries" />}>Settings › Media libraries</TextLink>.
                </Text>
              </Stack>
            </>
          )
        }
        placeholder={
          <EmptyState icon={FolderTree} title="Pick a Media library">
            Pick one in the list to see its Holdings.
          </EmptyState>
        }
      >
        {!atList && <Outlet />}
      </PickerLayout>
    </ListPage>
  );
}
