// Artists › <name> › Pull (#876): an Artist's details beside MusicBrainz's,
// a page of its own as the Release's Pull is.

import { useQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import { Card, DetailPage, Notice, RetryButton, Skeleton } from "kumimono";

import { getArtistOptions } from "@/client/@tanstack/react-query.gen";
import { ArtistPullPage } from "@/components/artist/pull-page";
import { usePageName, useParentName } from "@/components/shell/page-slots";
import { errorMessage } from "@/lib/format";

export const Route = createFileRoute("/_app/artists/$id_/pull")({
  staticData: {
    title: "Pull",
    parent: { title: "Artist", to: "/artists/$id", parent: { title: "Artists", to: "/artists" } },
  },
  component: Page,
});

function Page() {
  const { id: raw } = Route.useParams();
  const id = Number(raw);
  const artist = useQuery({ ...getArtistOptions({ path: { id } }), enabled: Number.isInteger(id) });
  usePageName("Pull");
  useParentName(artist.data?.name.display.value);
  if (artist.isPending) {
    return (
      <DetailPage>
        <Card>
          <Skeleton width="1/3" />
          <Skeleton />
          <Skeleton />
        </Card>
      </DetailPage>
    );
  }
  if (artist.isError) {
    return (
      <DetailPage>
        <Notice
          tone="danger"
          title="Couldn't load the Artist"
          actions={<RetryButton onClick={() => void artist.refetch()} />}
        >
          {errorMessage(artist.error)}
        </Notice>
      </DetailPage>
    );
  }
  return <ArtistPullPage key={id} artist={artist.data} />;
}
