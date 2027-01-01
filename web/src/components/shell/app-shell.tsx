// The signed-in layout, on the Kit's `AppShell`: the sidebar, the header with
// search, the "Live updates paused" strip while the stream is down, the page,
// and the status bar. The Kit draws the frame; this file says
// what goes in it, and the routes say what each page is called.

import { useQuery } from "@tanstack/react-query";
import { Link, useMatches, useRouteContext, useRouterState } from "@tanstack/react-router";
import { AppShell as KitAppShell, AppStrip, PageHeader, SidebarBrand, toast } from "kumimono";
import { WifiOff } from "lucide-react";
import { type ReactNode, useContext, useEffect, useMemo, useState } from "react";

import { listCollectionsOptions } from "@/client/@tanstack/react-query.gen";
import { Nav, ScopeSwitcher, SidebarFoot } from "@/components/shell/app-sidebar";
import { pathOf, useBackTo } from "@/components/shell/back-link";
import { Logo } from "@/components/shell/logo";
import { PagePartsContext, PageSlots } from "@/components/shell/page-slots";
import { SearchCommand } from "@/components/shell/search-command";
import { StatusBar } from "@/components/status-bar/status-bar";
import { useStatusTasks } from "@/components/status-bar/tasks";
import { clock } from "@/lib/format";
import type { Crumb } from "@/routes/__root";
import { LiveUpdatesProvider, useLiveEvent, useLiveStatus } from "@/live/live-updates";
import { ScopeProvider, useScope } from "@/lib/scope";

export function AppShell({ children }: { children: ReactNode }) {
  const { sessionEnded } = useRouteContext({ from: "__root__" });
  return (
    <LiveUpdatesProvider onUnauthenticated={() => void sessionEnded()}>
      <ScopeProvider>
        <Frame>{children}</Frame>
        <PingToasts />
      </ScopeProvider>
    </LiveUpdatesProvider>
  );
}

function Frame({ children }: { children: ReactNode }) {
  const [searching, setSearching] = useState(false);
  const tasks = useStatusTasks();
  const location = useShellLocation();
  useLiveMarker();

  return (
    <PageSlots>
      <KitAppShell
        brand={<SidebarBrand mark={<Logo small />} name="Discurator" link={<Link to="/" />} />}
        switcher={<ScopeSwitcher />}
        scope={useScopeName()}
        nav={<Nav />}
        sidebarFooter={<SidebarFoot />}
        strip={<LivePausedStrip />}
        statusBar={<StatusBar tasks={tasks} />}
        onSearch={() => setSearching(true)}
        location={location}
      >
        <Header />
        {children}
      </KitAppShell>
      <SearchCommand open={searching} onOpenChange={setSearching} />
    </PageSlots>
  );
}

/** Where the router is, once a navigation has finished, for the Kit's scroll and focus. */
function useShellLocation() {
  const path = useRouterState({ select: (s) => (s.resolvedLocation ?? s.location).pathname });
  const key = useRouterState({
    select: (s) => ((s.resolvedLocation ?? s.location).state as { __TSR_key?: string }).__TSR_key,
  });
  return useMemo(() => ({ path, key }), [path, key]);
}

/**
 * The header for the page shown: its title with its summary and actions, or,
 * for a page under another, a breadcrumb back to it. The page's actions stay
 * beside the breadcrumb on desktops, and open the page on phones.
 */
function Header() {
  const { primary, actions, summary, crumbs: own, name, parentName } = useContext(PagePartsContext);
  const { title, parent: heading, params } = usePageHeading();
  // The nearest crumb, named by the page when it knows a better name.
  const parent = heading && parentName ? { ...heading, title: parentName } : heading;
  const shown = name ?? title;
  const backTo = useBackTo();

  useEffect(() => {
    document.title = shown ? `${shown} · Discurator` : "Discurator";
  }, [shown]);

  if (own) return <PageHeader breadcrumb={own} primary={primary ?? undefined} context={actions} />;
  if (parent) {
    const crumbs = trail(parent).map((crumb) => ({
      label: crumb.title,
      link: <Link to={pathOf(crumb.to, params) as Crumb["to"]} onClick={backTo(crumb.to, params)} />,
    }));
    return <PageHeader breadcrumb={[...crumbs, { label: shown ?? "" }]} context={actions} />;
  }
  if (!title) return null;
  return (
    <PageHeader
      title={title}
      summary={summary ?? undefined}
      primary={primary ?? undefined}
      actions={actions}
    />
  );
}

/** The pages above this one, the top one first. */
function trail(parent: Crumb): Crumb[] {
  return parent.parent ? [...trail(parent.parent), parent] : [parent];
}

/** The Collection in scope, which phones show above a list page's title. */
function useScopeName(): string {
  const { scope } = useScope();
  const collections = useQuery(listCollectionsOptions());
  const name = scope === "all" ? undefined : collections.data?.find((c) => c.id === scope)?.name;
  return name ?? "All Collections";
}

/** Shown while the event stream is down; it clears itself on reconnecting. */
function LivePausedStrip() {
  const status = useLiveStatus();
  if (status.state !== "paused") return null;
  return (
    <AppStrip icon={WifiOff} detail={`Showing what was loaded at ${clock(status.since)}`}>
      Live updates paused. Reconnecting…
    </AppStrip>
  );
}

/** The live stream's state on `<html data-live>`, for the smoke tests to wait on. */
function useLiveMarker() {
  const { state } = useLiveStatus();
  useEffect(() => {
    document.documentElement.dataset.live = state;
    return () => {
      delete document.documentElement.dataset.live;
    };
  }, [state]);
}

/** A test event from `POST /api/events/dev-ping` (debug servers only). */
function PingToasts() {
  useLiveEvent("ping", (event) => {
    toast(`Test event: ${event.message}`);
  });
  return null;
}

/** The deepest matched route's title, and the page it sits under. */
function usePageHeading() {
  const matches = useMatches();
  const params = matches.at(-1)?.params as Record<string, string> | undefined;
  for (let i = matches.length - 1; i >= 0; i--) {
    const { title, parent } = matches[i].staticData ?? {};
    if (title) return { title, parent, params };
  }
  return { title: undefined, parent: undefined, params };
}
