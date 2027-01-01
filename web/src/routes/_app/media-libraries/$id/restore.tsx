// A Mirror's Restore tab (#1202): what its source lost and it still has. An
// Administrator's; any other library has none, and goes to its own page.

import { useQuery } from "@tanstack/react-query";
import { createFileRoute, redirect } from "@tanstack/react-router";
import { Strong } from "kumimono";

import { getMediaLibraryOptions } from "@/client/@tanstack/react-query.gen";
import { AdminNotice } from "@/components/admin-notice";
import { isMirror, knownLibrary } from "@/components/media-libraries/mirrors";
import { validateRestoreSearch } from "@/components/media-libraries/restore-search";
import { RestoreTab } from "@/components/media-libraries/restore-tab";
import { useIsAdmin } from "@/lib/admin";

export const Route = createFileRoute("/_app/media-libraries/$id/restore")({
  staticData: { title: "Media library", parent: { title: "Media libraries", to: "/media-libraries" } },
  validateSearch: validateRestoreSearch,
  beforeLoad: async ({ params: { id }, context }) => {
    const library = await knownLibrary(context.queryClient, id);
    if (library && !isMirror(library)) {
      throw redirect({ to: "/media-libraries/$id", params: { id }, replace: true });
    }
  },
  component: Page,
});

function Page() {
  const { id } = Route.useParams();
  const search = Route.useSearch();
  const admin = useIsAdmin();
  // The layout has loaded it, and shows its errors.
  const library = useQuery(getMediaLibraryOptions({ path: { id } })).data;
  if (!admin) {
    return (
      <AdminNotice>
        <Strong>Only an Administrator can restore from this Mirror.</Strong>
      </AdminNotice>
    );
  }
  return isMirror(library) ? <RestoreTab mirror={library} search={search} /> : null;
}
