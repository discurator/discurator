import { createFileRoute, redirect } from "@tanstack/react-router";

// Appearance became Preferences in 1.9 (#1156); old links still lead there.
export const Route = createFileRoute("/_app/settings/appearance")({
  beforeLoad: () => {
    throw redirect({ to: "/settings/preferences", replace: true });
  },
});
