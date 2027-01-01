import { createFileRoute, redirect } from "@tanstack/react-router";

// The landing page is Browse.
export const Route = createFileRoute("/_app/")({
  beforeLoad: () => {
    throw redirect({ to: "/browse", replace: true });
  },
});
