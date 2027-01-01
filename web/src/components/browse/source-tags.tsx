// Whether a Release or an Artist is linked to MusicBrainz and to Discogs, as
// the Kit's tags: dashed where it isn't, and "Suggested" when a Suggested
// link waits for the one it lacks (#700).

import { Link } from "@tanstack/react-router";
import { type TagItem, TagsCell } from "kumimono";

import type { MetadataSource } from "@/client";

export function SourcesCell({
  of,
  suggested,
  kind,
}: {
  of: { musicbrainz_id?: string | null; discogs_id?: number | null };
  suggested?: MetadataSource | null;
  kind: "release" | "artist";
}) {
  const tags: TagItem[] = [
    { label: "DG", mono: true, missing: of.discogs_id != null ? undefined : "Not linked to Discogs" },
    { label: "MB", mono: true, missing: of.musicbrainz_id ? undefined : "Not linked to MusicBrainz" },
  ];
  if (suggested) {
    tags.push({ label: "Suggested", link: <Link to="/suggested-links" search={{ kind, source: suggested }} /> });
  }
  return <TagsCell tags={tags} />;
}
