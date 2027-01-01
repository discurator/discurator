import { createFileRoute, Outlet, redirect } from "@tanstack/react-router";
import { StandalonePage, useLocales } from "kumimono";

import { meOptions } from "@/client/@tanstack/react-query.gen";
import { CopySheetHost } from "@/components/copy/copy-sheet";
import { copySearch } from "@/components/copy/open";
import { AppShell } from "@/components/shell/app-shell";
import { Logo } from "@/components/shell/logo";
import { isUnauthenticated } from "@/lib/auth";
import { useKeepBrowserChoices } from "@/lib/preferences";

// Every signed-in page sits under this pathless layout: it checks the
// session first, and sends anyone signed out to sign-in, coming back here.
export const Route = createFileRoute("/_app")({
  // `?copy=<id>` on any page opens that Copy's Sheet over it.
  validateSearch: copySearch,
  beforeLoad: async ({ context, location }) => {
    try {
      await context.queryClient.ensureQueryData({ ...meOptions(), staleTime: Infinity });
    } catch (error) {
      if (isUnauthenticated(error)) {
        throw redirect({ to: "/sign-in", search: { redirect: location.href }, replace: true });
      }
      throw error;
    }
  },
  component: Layout,
  pendingComponent: Pending,
});

function Layout() {
  useKeepBrowserChoices();
  // So that the sidebar's and the status bar's numbers and times are written
  // again when the User picks another locale or time zone (lib/format.ts).
  useLocales();
  return (
    <AppShell>
      <Outlet />
      <CopySheetHost />
    </AppShell>
  );
}

/** While the session is checked, on the first visit only. */
function Pending() {
  return <StandalonePage logo={<Logo />} title="Discurator" description="Loading…" />;
}
