import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { createFileRoute, Navigate, notFound, useNavigate } from "@tanstack/react-router";

import { getMediaLibraryOptions } from "@/client/@tanstack/react-query.gen";
import { type DryRunSearch, dryRunViews, FollowDryRunPage } from "@/components/media-libraries/follow-dry-run";
import { type FormPart, MediaLibraryForm } from "@/components/settings/media-library-form";
import { MediaLibraryView } from "@/components/settings/media-library-view";
import { usePageName } from "@/components/shell/page-slots";
import { ErrorAlert, RowsSkeleton } from "@/components/states";
import { useIsAdmin } from "@/lib/admin";
import { errorCode, errorMessage } from "@/lib/format";

export const Route = createFileRoute("/_app/settings/media-libraries/$id")({
  staticData: {
    title: "Media library",
    parent: { title: "Media libraries", to: "/settings/media-libraries", parent: { title: "Settings", to: "/settings" } },
  },
  params: {
    parse: ({ id }) => {
      if (!/^\d+$/.test(id)) throw notFound();
      return { id };
    },
  },
  validateSearch: (search: Record<string, unknown>): { part?: FormPart } & DryRunSearch => {
    const files = dryRunViews.find((view) => view === search.files);
    const page = Number(search.page);
    return {
      ...(search.part === "naming" && { part: "naming" as const }),
      ...(files && { files }),
      ...(typeof search.q === "string" && search.q.trim() && { q: search.q.trim() }),
      ...(Number.isInteger(page) && page > 1 && { page }),
    };
  },
  component: Page,
});

function Page() {
  const { id } = Route.useParams();
  const { part, ...dryRun } = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const library = useQuery(getMediaLibraryOptions({ path: { id: Number(id) } }));
  usePageName(library.data?.name);
  const admin = useIsAdmin();
  const inDryRun = library.data?.follow_dry_run != null;
  // The library whose dry run was here: once that has made it a Mirror, its page opens.
  const [before, setBefore] = useState<number>();
  if (inDryRun && before !== library.data?.id) setBefore(library.data?.id);
  if (library.isPending) return <RowsSkeleton rows={4} />;
  if (library.isError) {
    return errorCode(library.error) === "not_found" ? (
      <ErrorAlert title="There's no such Media library">It may have been deleted.</ErrorAlert>
    ) : (
      <ErrorAlert title="Couldn't load the Media library" onRetry={() => void library.refetch()}>
        {errorMessage(library.error)}
      </ErrorAlert>
    );
  }
  if (!admin) return <MediaLibraryView library={library.data} />;
  if (inDryRun) {
    return (
      <FollowDryRunPage
        key={library.data.id}
        library={library.data}
        search={dryRun}
        onSearch={(search) => void navigate({ search, replace: true })}
      />
    );
  }
  if (library.data.follows && before === library.data.id) {
    return <Navigate to="/media-libraries/$id" params={{ id: library.data.id }} replace />;
  }
  // Keyed so another library's page starts from its own settings.
  return <MediaLibraryForm key={library.data.id} library={library.data} part={part} />;
}
