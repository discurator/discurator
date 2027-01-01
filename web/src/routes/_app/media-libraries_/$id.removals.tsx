// Media libraries › <Mirror> › What would go (#1201): the Holdings a paused
// Mirror would remove, on a page of its own rather than beside the column of
// libraries. Every User can read it.

import { useQuery } from "@tanstack/react-query";
import { createFileRoute, Link, notFound } from "@tanstack/react-router";
import { Button, ListPage, ObjectHeaderSkeleton } from "kumimono";
import { FolderTree } from "lucide-react";

import { getMediaLibraryOptions } from "@/client/@tanstack/react-query.gen";
import { isMirror } from "@/components/media-libraries/mirrors";
import { RemovalsPage } from "@/components/media-libraries/removals";
import { usePageName, useParentName } from "@/components/shell/page-slots";
import { EmptyState, ErrorAlert, RowsSkeleton } from "@/components/states";
import { errorCode, errorMessage } from "@/lib/format";

export const Route = createFileRoute("/_app/media-libraries_/$id/removals")({
  staticData: {
    title: "What would go",
    parent: {
      title: "Media library",
      to: "/media-libraries/$id",
      parent: { title: "Media libraries", to: "/media-libraries" },
    },
  },
  beforeLoad: ({ params }) => {
    if (!/^\d+$/.test(params.id)) throw notFound();
  },
  validateSearch: (search: Record<string, unknown>): { page?: number } => {
    const page = Number(search.page);
    return Number.isInteger(page) && page > 1 ? { page } : {};
  },
  component: Page,
});

function Page() {
  const id = Number(Route.useParams().id);
  const { page = 1 } = Route.useSearch();
  const navigate = Route.useNavigate();
  const library = useQuery(getMediaLibraryOptions({ path: { id } }));
  usePageName("What would go");
  useParentName(library.data?.name);
  return (
    <ListPage>
      {library.isPending ? (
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
      ) : isMirror(library.data) ? (
        <RemovalsPage mirror={library.data} page={page} onPage={(to) => void navigate({ search: { page: to } })} />
      ) : (
        <EmptyState
          icon={FolderTree}
          title={`${library.data.name} isn't a Mirror`}
          actions={
            <Button icon={FolderTree} link={<Link to="/media-libraries/$id" params={{ id }} />}>
              Open Media library
            </Button>
          }
        >
          Only a Mirror removes what another library no longer has.
        </EmptyState>
      )}
    </ListPage>
  );
}
