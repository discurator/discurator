// The tab a Media library's page opens on: its Holdings, or for a Mirror how
// it's kept in step (#1200), whose Holdings are the next tab
// (`holdings.tsx`). The library's name, Agent and tabs are the layout's
// (`../$id.tsx`).

import { useQuery } from "@tanstack/react-query";
import { createFileRoute, redirect } from "@tanstack/react-router";

import { getMediaLibraryOptions } from "@/client/@tanstack/react-query.gen";
import { useAgents, useMediaLibraries } from "@/components/jobs/hooks";
import { validateHoldingsSearch } from "@/components/media-libraries/holding-search";
import { HoldingsTab } from "@/components/media-libraries/holdings-tab";
import { MirrorTab } from "@/components/media-libraries/mirror-tab";
import { isMirror, knownLibrary, standings } from "@/components/media-libraries/mirrors";
import { restoreListView } from "@/lib/list-views";

export const Route = createFileRoute("/_app/media-libraries/$id/")({
  staticData: { title: "Media library", parent: { title: "Media libraries", to: "/media-libraries" } },
  validateSearch: validateHoldingsSearch,
  beforeLoad: async (load) => {
    const { id } = load.params;
    const library = await knownLibrary(load.context.queryClient, id);
    if (isMirror(library)) {
      // A link to its Holdings, such as one to a Holding's Sheet, from
      // somewhere that doesn't know it's a Mirror.
      if (Object.values(load.search).some((value) => value !== undefined)) {
        throw redirect({ to: "/media-libraries/$id/holdings", params: { id }, search: load.search, replace: true });
      }
      return;
    }
    // Opened with no parameters: the User's saved sort and filters (#384).
    restoreListView(load, "holdings", `/media-libraries/${id}`, validateHoldingsSearch);
  },
  component: Page,
});

function Page() {
  const { id } = Route.useParams();
  const search = Route.useSearch();
  const libraries = useMediaLibraries();
  const agents = useAgents();
  // The layout has loaded it, and shows its errors.
  const library = useQuery(getMediaLibraryOptions({ path: { id } })).data;
  if (!library) return null;
  if (!isMirror(library)) return <HoldingsTab library={library} search={search} />;
  const source = libraries.get(library.follows.source_media_library_id);
  return (
    <MirrorTab
      mirror={library}
      source={source}
      agent={agents.get(library.agent_id)}
      sourceAgent={source && agents.get(source.agent_id)}
      standing={standings(libraries, agents)(library)}
    />
  );
}
