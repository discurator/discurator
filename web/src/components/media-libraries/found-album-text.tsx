// How the Scan review (#79) says things about a Found album: its files, its
// logs' claims, a suggestion's source, and its proposal. Shared
// by the list and the album's Sheet.

import { useQuery } from "@tanstack/react-query";

import type { CopyChoice, Engine, FoundAlbum, FoundLog, ReleaseChoice, Suggestion, SuggestionSource } from "@/client";
import { getCopyOptions, getReleaseOptions } from "@/client/@tanstack/react-query.gen";
import { holdingFormatName } from "@/components/media-libraries/holding-search";
import type { useCollections } from "@/lib/catalogue";
import { bytes } from "@/lib/format";

/** Where a suggestion's Release is from. */
export const suggestionSources: Record<SuggestionSource, string> = {
  discurator: "Already in Discurator",
  musicbrainz: "MusicBrainz",
  discogs: "Discogs",
};

/** "21 FLAC · 688 MB · 2 discs", "1 APE kept as is", "loose, by their tags". */
export function filesLine(album: FoundAlbum): string {
  const full = ["flac", "mp3", "mp4", "ogg_vorbis", "opus"];
  const kept = album.formats.filter((f) => !full.includes(f));
  const formats = [
    ...album.formats.filter((f) => full.includes(f)).map((f) => holdingFormatName(f)),
    ...(kept.length ? [`${kept.map((f) => f.toUpperCase()).join(" + ")} kept as is`] : []),
  ].join(" + ");
  const parts = [
    kept.length && kept.length === album.formats.length
      ? `${album.track_count} ${album.track_count === 1 ? "file" : "files"}, ${formats}`
      : `${album.track_count} ${formats || "track"}${album.track_count === 1 ? " file" : " files"}`,
    bytes(album.size),
  ];
  if (album.disc_count > 1) parts.push(album.own_folder ? `${album.disc_count} discs` : `${album.disc_count} discs joined`);
  else if (!album.own_folder) parts.push("loose files, by their tags");
  return parts.join(" · ");
}

const engines: Record<Engine, string> = {
  eac: "EAC",
  xld: "XLD",
  whipper: "whipper",
  dbpoweramp: "dBpoweramp",
  cuetools: "CUETools",
};

/** "EAC 1.6", or "EAC 1.6 ×2" for an album with two such logs. */
export function logsLine(logs: FoundLog[]): string | undefined {
  if (logs.length === 0) return undefined;
  const first = logs[0].log;
  const name = first.engine ? `${engines[first.engine]}${first.engine_version ? ` ${first.engine_version}` : ""}` : "A log";
  return logs.length > 1 ? `${name} ×${logs.length}` : name;
}

/** What the logs claim of AccurateRip: "AccurateRip 21 of 21 (claimed)". */
export function claimLine(logs: FoundLog[]): string | undefined {
  const tracks = logs.flatMap((l) => l.log.tracks);
  const looked = tracks.filter((t) => t.accuraterip);
  if (looked.length === 0) return undefined;
  const accurate = looked.filter((t) => t.accuraterip!.accurate).length;
  return `AccurateRip ${accurate} of ${tracks.length} (claimed)`;
}

/** The suggestion the album's proposal goes by, if its Release is one. */
export function proposedSuggestion(album: FoundAlbum): Suggestion | undefined {
  const release = album.proposal.release;
  if (!release) return undefined;
  return album.suggestions.find((s) => sameRelease(s, release));
}

export function sameRelease(s: Suggestion, choice: ReleaseChoice): boolean {
  switch (choice.from) {
    case "release":
      return s.release_id === choice.release_id;
    case "musicbrainz":
      return s.musicbrainz_id === choice.musicbrainz_id;
    case "discogs":
      return s.discogs_id === choice.discogs_id;
    case "tags":
      return false;
  }
}

/**
 * The proposal's Release as a line: a suggestion's title and artist, a
 * Release here by its title (fetched when no suggestion names it), or "From
 * its tags".
 */
export function useReleaseLine(album: FoundAlbum): string | undefined {
  const release = album.proposal.release;
  const suggestion = proposedSuggestion(album);
  const ours = release?.from === "release" && !suggestion ? release.release_id : undefined;
  const fetched = useQuery({ ...getReleaseOptions({ path: { id: ours ?? 0 } }), enabled: ours != null, retry: false });
  if (!release) return undefined;
  if (suggestion) return [suggestion.title, suggestion.artist].filter(Boolean).join(" · ");
  if (release.from === "tags") return `From its tags: ${[album.title, album.album_artist].filter(Boolean).join(" · ") || "untitled"}`;
  if (release.from === "release") return fetched.data ? fetched.data.title.display.value : "A Release here";
  return release.from === "musicbrainz" ? "A MusicBrainz release" : "A Discogs release";
}

/** "New Digital Copy · Digital music", "Files of Copy · Alex's CDs", "Holding only". */
export function useCopyLine(copy: CopyChoice, collections: ReturnType<typeof useCollections>): string {
  const copyId = copy.kind === "files_of_copy" ? copy.copy_id : undefined;
  const fetched = useQuery({ ...getCopyOptions({ path: { id: copyId ?? 0 } }), enabled: copyId != null, retry: false });
  switch (copy.kind) {
    case "new_digital_copy":
      return `New Digital Copy · ${collections.byId.get(copy.collection_id)?.name ?? "a Collection"}`;
    case "holding_only":
      return "Holding only";
    case "files_of_copy": {
      const collection = fetched.data ? collections.byId.get(fetched.data.collection_id)?.name : undefined;
      return collection ? `Files of Copy · ${collection}` : "Files of a Copy";
    }
  }
}
