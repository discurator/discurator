// A Media library as a User who isn't an Administrator sees it: its settings as
// facts, with nothing to change.

import { useQuery } from "@tanstack/react-query";
import { Card, EmptyValue, Fact, Facts, SectionHeading } from "kumimono";
import { FolderTree } from "lucide-react";

import type { MediaLibrary } from "@/client";
import { listAgentsOptions } from "@/client/@tanstack/react-query.gen";
import { AdminNotice } from "@/components/admin-notice";
import { useMediaLibraries } from "@/components/jobs/hooks";
import { AgentPresence, OpenLibrary } from "@/components/media-libraries/library";
import { count, hoursText } from "@/components/media-libraries/mirrors";
import { withoutOriginal } from "@/components/settings/variant-preferences";
import { bytes, formatNumber } from "@/lib/format";

function variants(entries: string[]): string {
  const preferred = withoutOriginal(entries);
  return preferred.length ? `${preferred.join(", ")}, then the Original` : "Originals only";
}

export function MediaLibraryView({ library }: { library: MediaLibrary }) {
  const agents = useQuery(listAgentsOptions());
  const agent = agents.data?.find((a) => a.id === library.agent_id);
  const retention = library.trash_retention_days;
  const { follows } = library;
  const from = useMediaLibraries().get(follows?.source_media_library_id ?? 0)?.name ?? "its source";
  return (
    <>
      <OpenLibrary library={library} />
      <SectionHeading
        title={library.name}
        description={[follows && `Mirror of ${from}`, count(library.holding_count, "Holding")].filter(Boolean).join(" · ")}
      />
      <AdminNotice />
      <Card
        icon={FolderTree}
        title="Media library"
        level={3}
        footer="Only an Administrator can change, move or delete it, or empty its trash."
      >
        <Facts>
          <Fact label="Agent">
            <AgentPresence agent={agent} />
          </Fact>
          <Fact label="Root" mono>
            {library.root_path}
          </Fact>
          {follows ? (
            <Fact label="Names, tags and covers">The same as {from}'s</Fact>
          ) : (
            <>
              <Fact label="Folder" mono>
                {library.folder_pattern || <EmptyValue>None</EmptyValue>}
              </Fact>
              <Fact label="Medium subfolder" mono>
                {library.medium_pattern || <EmptyValue>None</EmptyValue>}
              </Fact>
              <Fact label="Track file" mono>
                {library.track_pattern || <EmptyValue>None</EmptyValue>}
              </Fact>
              <Fact label="Names in paths">{variants(library.path_variants)}</Fact>
              <Fact label="Names in tags">{variants(library.tag_variants)}</Fact>
              <Fact label="Front cover">
                {[library.embed_front_cover && "embedded in each file", library.write_cover_sidecar && "beside the files"]
                  .filter(Boolean)
                  .join(", ") || "Not written"}
              </Fact>
            </>
          )}
          {follows && !follows.same_agent && (
            <>
              <Fact label="Highest speed">
                {follows.max_mbit_per_second == null ? "No limit" : `${formatNumber(follows.max_mbit_per_second)} Mbit/s`}
              </Fact>
              <Fact label="Copies">
                {follows.copying_hours ? `${hoursText(follows.copying_hours)}, the server's time` : "At any time"}
              </Fact>
            </>
          )}
          {library.excluded_paths.length > 0 && (
            <Fact label="Excluded paths" mono>
              {library.excluded_paths.join(", ")}
            </Fact>
          )}
          <Fact label="Trash">
            {library.trash_size > 0 ? bytes(library.trash_size) : "Empty"}
            {retention != null && ` · emptied after ${retention} ${retention === 1 ? "day" : "days"}`}
          </Fact>
        </Facts>
      </Card>
    </>
  );
}
