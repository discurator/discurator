// A library's History tab (#541): the changes to its settings, for every
// User; only an Administrator, who may change a library, gets Undo.

import { useQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import { NarrowPage } from "kumimono";

import { getMediaLibraryOptions } from "@/client/@tanstack/react-query.gen";
import { ObjectHistory } from "@/components/history/object-history";

export const Route = createFileRoute("/_app/media-libraries/$id/history")({
  staticData: { title: "Media library", parent: { title: "Media libraries", to: "/media-libraries" } },
  component: Page,
});

function Page() {
  const { id } = Route.useParams();
  const library = useQuery(getMediaLibraryOptions({ path: { id } }));
  return (
    <NarrowPage>
      <ObjectHistory object="media_library" id={id} name={library.data?.name ?? "This Media library"} />
    </NarrowPage>
  );
}
