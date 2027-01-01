import { createFileRoute, Navigate } from "@tanstack/react-router";
import { useIsPhone } from "kumimono";

export const Route = createFileRoute("/_app/settings/")({
  component: SettingsIndex,
});

// On desktops the nav is beside every section, so `/settings` opens the
// first. On phones it is the list of sections, which the layout shows; on
// the way back to it this can mount before the layout knows it's there.
function SettingsIndex() {
  const phone = useIsPhone();
  return phone ? null : <Navigate to="/settings/preferences" replace />;
}
