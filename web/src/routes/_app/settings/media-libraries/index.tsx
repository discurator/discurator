import { useQuery } from "@tanstack/react-query";
import { createFileRoute, Link } from "@tanstack/react-router";
import { Button, Code, ItemRow, ItemRows, SectionHeading, Text } from "kumimono";
import { FolderTree, Plus } from "lucide-react";

import { listAgentsOptions, listMediaLibrariesOptions } from "@/client/@tanstack/react-query.gen";
import { AdminNotice } from "@/components/admin-notice";
import { AgentPresence, RootBadge } from "@/components/media-libraries/library";
import { count, withMirrors } from "@/components/media-libraries/mirrors";
import { EmptyState, ErrorAlert, RowsSkeleton } from "@/components/states";
import { useIsAdmin } from "@/lib/admin";
import { bytes, errorMessage } from "@/lib/format";

export const Route = createFileRoute("/_app/settings/media-libraries/")({
  component: Page,
});

function Page() {
  const libraries = useQuery(listMediaLibrariesOptions());
  const agents = useQuery(listAgentsOptions());
  const byId = new Map(agents.data?.map((agent) => [agent.id, agent]));
  const names = new Map(libraries.data?.map((library) => [library.id, library.name]));
  const admin = useIsAdmin();
  const create = admin && (
    <Button icon={Plus} link={<Link to="/settings/media-libraries/new" />}>
      New Media library
    </Button>
  );
  return (
    <>
      <SectionHeading
        title="Media libraries"
        description="Trees of audio files on an Agent's machine: where Rips go, and how their folders, files and tags are named."
        actions={libraries.data?.length && create ? create : undefined}
      />
      {!admin && <AdminNotice />}
      {libraries.isPending ? (
        <RowsSkeleton rows={2} />
      ) : libraries.isError ? (
        <ErrorAlert title="Couldn't load the Media libraries" onRetry={() => void libraries.refetch()}>
          {errorMessage(libraries.error)}
        </ErrorAlert>
      ) : libraries.data.length === 0 ? (
        <EmptyState icon={FolderTree} title="No Media libraries yet" actions={create || undefined}>
          A Media library lives under a root that an Agent which can host Media libraries allows in its configuration.
          {!admin && " An Administrator makes them."}
        </EmptyState>
      ) : (
        <ItemRows label="Media libraries">
          {withMirrors(libraries.data).map((library) => (
            <ItemRow
              key={library.id}
              title={library.name}
              badges={<RootBadge library={library} />}
              description={<AgentPresence agent={byId.get(library.agent_id)} />}
              detail={
                library.follows
                  ? `Mirror of ${names.get(library.follows.source_media_library_id) ?? "…"}`
                  : count(library.holding_count, "Holding")
              }
              link={<Link to="/settings/media-libraries/$id" params={{ id: String(library.id) }} />}
            >
              <Code>{library.root_path}</Code>
              {library.trash_size > 0 && (
                <Text size="small" muted>
                  {bytes(library.trash_size)} in the trash
                </Text>
              )}
            </ItemRow>
          ))}
        </ItemRows>
      )}
    </>
  );
}
