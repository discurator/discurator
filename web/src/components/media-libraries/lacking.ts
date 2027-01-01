// What a library lacks of the one it takes over from (#1203, #1177): Holding
// by Holding, before a Mirror takes over (`take-over.tsx`) and before its old
// source is forgotten (`taken-over.tsx`). All of it is loaded at once, so
// that it can be filtered and sorted here: the server lists it by folder
// alone, and the kinds that need no word (renamed and kept) with the rest.

import { queryOptions } from "@tanstack/react-query";

import { type LackingHolding, type LackingKind, listMediaLibraryLacking } from "@/client";
import { count } from "@/components/media-libraries/mirrors";
import { bytes } from "@/lib/format";

export type Lacking = {
  /** How many Holdings it lacks something of: what the Administrator agrees to, and what goes back as `lacking_holdings`. */
  holdings: number;
  files: number;
  bytes: number;
  /** How many it has that the other has no longer, which stay. */
  kept: number;
  /** How many have every file, some of them at older paths. */
  renamed: number;
  /** Those it lacks something of. */
  rows: LackingHolding[];
};

const PAGE = 500;

/** `sourceId`: the library it took over from, once it has. */
export function lackingOptions(id: number, sourceId?: number) {
  return queryOptions({
    // As the generated keys are, so that `live/invalidations.ts` finds it.
    queryKey: [{ _id: "listMediaLibraryLacking", path: { id }, query: { source_media_library_id: sourceId } }],
    queryFn: async ({ signal }): Promise<Lacking> => {
      const all: LackingHolding[] = [];
      for (;;) {
        const { data } = await listMediaLibraryLacking({
          path: { id },
          query: { source_media_library_id: sourceId, limit: PAGE, offset: all.length },
          signal,
          throwOnError: true,
        });
        all.push(...data.lacking);
        if (data.lacking.length > 0 && all.length < data.total) continue;
        const { holdings, files, bytes, kept } = data;
        return {
          holdings,
          files,
          bytes,
          kept,
          renamed: all.filter((it) => it.kind === "renamed").length,
          rows: all.filter((it) => it.kind !== "renamed" && it.kind !== "kept"),
        };
      }
    },
  });
}

export const lackingId = (it: LackingHolding): string =>
  it.rip_id != null ? `rip:${it.rip_id}` : `holding:${it.source_holding_id}`;

/** What's missing of one, before the Mirror takes over. */
export const lackingWords: Record<LackingKind, string> = {
  missing: "Never copied",
  staged_rip: "Rip still staged",
  incomplete: "Partly copied",
  outdated: "Older here",
  renamed: "Older path here",
  kept: "Only here",
};

/** "11 files, 298 MB": the files of one that are lacking. */
export function filesText(it: LackingHolding): string {
  return `${count(it.missing_files + it.outdated_files, "file")}, ${bytes(it.bytes)}`;
}
