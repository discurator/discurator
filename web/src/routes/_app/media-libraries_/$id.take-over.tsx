// Media libraries › <Mirror> › Take over (#1203): a Mirror becomes the
// library its source was, on a page of its own rather than beside the column
// of libraries. An Administrator's.

import { useQuery } from "@tanstack/react-query";
import { createFileRoute, Navigate, notFound } from "@tanstack/react-router";
import { ListPage, ObjectHeaderSkeleton, Strong } from "kumimono";

import { getMediaLibraryOptions } from "@/client/@tanstack/react-query.gen";
import { AdminNotice } from "@/components/admin-notice";
import { isMirror } from "@/components/media-libraries/mirrors";
import { TakeOverPage } from "@/components/media-libraries/take-over";
import { usePageName, useParentName } from "@/components/shell/page-slots";
import { ErrorAlert, RowsSkeleton } from "@/components/states";
import { useIsAdmin } from "@/lib/admin";
import { errorCode, errorMessage } from "@/lib/format";

export const Route = createFileRoute("/_app/media-libraries_/$id/take-over")({
  staticData: {
    title: "Take over",
    parent: {
      title: "Media library",
      to: "/media-libraries/$id",
      parent: { title: "Media libraries", to: "/media-libraries" },
    },
  },
  beforeLoad: ({ params }) => {
    if (!/^\d+$/.test(params.id)) throw notFound();
  },
  component: Page,
});

function Page() {
  const id = Number(Route.useParams().id);
  const admin = useIsAdmin();
  const library = useQuery(getMediaLibraryOptions({ path: { id } }));
  usePageName("Take over");
  useParentName(library.data?.name);
  // One that has taken over, here or in another tab, is an ordinary library now.
  if (library.data && !isMirror(library.data)) {
    return <Navigate to="/media-libraries/$id" params={{ id }} replace />;
  }
  return (
    <ListPage>
      {!admin ? (
        <AdminNotice>
          <Strong>Only an Administrator can let a Mirror take over.</Strong>
        </AdminNotice>
      ) : library.isPending ? (
        <>
          <ObjectHeaderSkeleton />
          <RowsSkeleton rows={6} />
        </>
      ) : library.isError ? (
        errorCode(library.error) === "not_found" ? (
          <ErrorAlert title="There's no such Media library">It may have been deleted.</ErrorAlert>
        ) : (
          <ErrorAlert title="Couldn't load the Media library" onRetry={() => void library.refetch()}>
            {errorMessage(library.error)}
          </ErrorAlert>
        )
      ) : (
        isMirror(library.data) && <TakeOverPage mirror={library.data} />
      )}
    </ListPage>
  );
}
