// A Mirror's Holdings (#1200), a tab of their own since its page opens on
// how it's kept in step. Any other library's are its page (`index.tsx`).

import { useQuery } from "@tanstack/react-query";
import { createFileRoute, redirect } from "@tanstack/react-router";

import { getMediaLibraryOptions } from "@/client/@tanstack/react-query.gen";
import { validateHoldingsSearch } from "@/components/media-libraries/holding-search";
import { HoldingsTab } from "@/components/media-libraries/holdings-tab";
import { isMirror, knownLibrary } from "@/components/media-libraries/mirrors";
import { restoreListView } from "@/lib/list-views";

export const Route = createFileRoute("/_app/media-libraries/$id/holdings")({
  staticData: { title: "Media library", parent: { title: "Media libraries", to: "/media-libraries" } },
  validateSearch: validateHoldingsSearch,
  beforeLoad: async (load) => {
    const { id } = load.params;
    const library = await knownLibrary(load.context.queryClient, id);
    if (library && !isMirror(library)) {
      throw redirect({ to: "/media-libraries/$id", params: { id }, search: load.search, replace: true });
    }
    restoreListView(load, "holdings", `/media-libraries/${id}/holdings`, validateHoldingsSearch);
  },
  component: Page,
});

function Page() {
  const { id } = Route.useParams();
  const search = Route.useSearch();
  // The layout has loaded it, and shows its errors.
  const library = useQuery(getMediaLibraryOptions({ path: { id } })).data;
  return library ? <HoldingsTab library={library} search={search} /> : null;
}
