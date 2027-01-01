import { createFileRoute, Link, Outlet, useMatches, useMatchRoute } from "@tanstack/react-router";
import { SettingsLayout, useIsPhone } from "kumimono";

import { settingsGroups } from "@/components/settings/nav";
import { useIsAdmin } from "@/lib/admin";

// Settings: the User's own (Preferences, Names and Variants, API tokens,
// Discogs) and the shared ones (Agents and Drives, Media libraries, the MCP
// server, and for an Administrator the Users), in a nav beside the page. On
// phones `/settings` is that nav, and each section has a way back to it.
export const Route = createFileRoute("/_app/settings")({
  staticData: { title: "Settings" },
  component: Layout,
});

function Layout() {
  const matchRoute = useMatchRoute();
  const atList = !!matchRoute({ to: "/settings" });
  const phone = useIsPhone();
  const admin = useIsAdmin();
  // A page with a breadcrumb (a Media library) has the header's back button.
  const underParent = useMatches({ select: (matches) => matches.some((m) => m.staticData?.parent) });
  return (
    <SettingsLayout
      groups={settingsGroups(admin)}
      back={underParent ? undefined : { label: "Settings", link: <Link to="/settings" /> }}
    >
      {phone && atList ? undefined : <Outlet />}
    </SettingsLayout>
  );
}
