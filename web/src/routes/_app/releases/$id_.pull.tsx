// Releases › <title> › Pull (#874): the Release beside both its sources,
// a page of its own rather than under the Release's tabs.

import { useQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import { Card, DetailPage, Notice, RetryButton, Skeleton } from "kumimono";

import { getReleaseOptions } from "@/client/@tanstack/react-query.gen";
import { PullPage } from "@/components/release/pull-page";
import { usePageName, useParentName } from "@/components/shell/page-slots";
import { errorMessage } from "@/lib/format";

export const Route = createFileRoute("/_app/releases/$id_/pull")({
  staticData: {
    title: "Pull",
    parent: { title: "Release", to: "/releases/$id", parent: { title: "Releases", to: "/releases" } },
  },
  component: Page,
});

function Page() {
  const { id: raw } = Route.useParams();
  const id = Number(raw);
  const release = useQuery({ ...getReleaseOptions({ path: { id } }), enabled: Number.isInteger(id) });
  usePageName("Pull");
  useParentName(release.data?.title.display.value);
  if (release.isPending) {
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
  if (release.isError) {
    return (
      <DetailPage>
        <Notice
          tone="danger"
          title="Couldn't load the Release"
          actions={<RetryButton onClick={() => void release.refetch()} />}
        >
          {errorMessage(release.error)}
        </Notice>
      </DetailPage>
    );
  }
  return <PullPage key={id} release={release.data} />;
}
