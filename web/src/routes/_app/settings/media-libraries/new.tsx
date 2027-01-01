import { createFileRoute } from "@tanstack/react-router";

import { AdminNotice } from "@/components/admin-notice";
import { MediaLibraryForm } from "@/components/settings/media-library-form";
import { useIsAdmin } from "@/lib/admin";

export const Route = createFileRoute("/_app/settings/media-libraries/new")({
  staticData: {
    title: "New Media library",
    parent: { title: "Media libraries", to: "/settings/media-libraries", parent: { title: "Settings", to: "/settings" } },
  },
  // The library to make a Mirror of (#1200): its page links here.
  validateSearch: (search: Record<string, unknown>): { mirror_of?: number } => {
    const id = Number(search.mirror_of);
    return Number.isSafeInteger(id) && id > 0 ? { mirror_of: id } : {};
  },
  component: Page,
});

function Page() {
  const { mirror_of } = Route.useSearch();
  // Nothing links here for a User who isn't an Administrator, but a URL still
  // can.
  return useIsAdmin() ? <MediaLibraryForm key={mirror_of} part={undefined} mirrorOf={mirror_of} /> : <AdminNotice />;
}
