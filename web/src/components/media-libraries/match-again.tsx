// Matching a library's Found albums again, several at once (#1093, #1097):
// the ones picked, or every one waiting for review, with
// `POST /api/media-libraries/{id}/found-albums/match`. Each forgets its
// suggestions and `lookup_failed` and waits for the library's runner, which
// looks things up as the Scan that found it did; a Release or Copy an
// Administrator chose is kept. Their rows say "Matching" at once
// (`foundAlbumsChanged`), and the Scan tab's matching card follows them from
// the Scan's `unmatched`.

import { type QueryClient, useMutation, useQueryClient } from "@tanstack/react-query";
import { Confirm, toast } from "kumimono";

import type { FoundAlbum, FoundAlbumPage, ListFoundAlbumsData } from "@/client";
import { matchFoundAlbumsMutation } from "@/client/@tanstack/react-query.gen";
import { isAdminOnly } from "@/lib/admin";
import { errorMessage, formatNumber } from "@/lib/format";
import { on } from "@/live/invalidations";

import { type AlbumChange, foundAlbumsChanged } from "./found-album-cache";

function albums(count: number): string {
  return count === 1 ? "1 Found album" : `${formatNumber(count)} Found albums`;
}

/** What a waiting album is while it waits to be matched again. */
const waiting: Partial<FoundAlbum> = { matched: false, suggestions: [], lookup_failed: null };

/** The cached rows waiting for review: every one, or those `ids` names. */
function pendingRows(queryClient: QueryClient, libraryId: number, ids?: number[]): AlbumChange[] {
  const changes = new Map<number, AlbumChange>();
  for (const query of queryClient.getQueryCache().findAll({ queryKey: on("listFoundAlbums", libraryId) })) {
    const key = query.queryKey[0] as Pick<ListFoundAlbumsData, "query">;
    if (key.query?.state !== "pending") continue;
    for (const album of (query.state.data as FoundAlbumPage | undefined)?.found_albums ?? []) {
      if (ids && !ids.includes(album.id)) continue;
      changes.set(album.id, { id: album.id, media_library_id: libraryId, from: "pending", to: "pending", patch: waiting });
    }
  }
  return [...changes.values()];
}

/** Match again the albums `ids` names, or every one waiting when it is left out. */
export function useMatchAgain(libraryId: number, onDone?: () => void) {
  const queryClient = useQueryClient();
  const mutation = useMutation({
    ...matchFoundAlbumsMutation(),
    onSuccess: ({ count }, { body }) => {
      void foundAlbumsChanged(queryClient, pendingRows(queryClient, libraryId, body.ids ?? undefined));
      if (count === 0) toast.success("None of them waits for review");
      else toast.success(`Matching ${albums(count)} again`);
      onDone?.();
    },
    onError: (error) =>
      !isAdminOnly(error) && toast.danger("Couldn't match them again", { description: errorMessage(error) }),
  });
  return {
    matchAgain: (ids?: number[]) => mutation.mutate({ path: { id: libraryId }, body: ids ? { ids } : {} }),
    busy: mutation.isPending,
  };
}

/** "Match all again", asked first: it can take hours, and meanwhile none of them can be confirmed. */
export function MatchAllAgainDialog({
  libraryId,
  count,
  open,
  onOpenChange,
}: {
  libraryId: number;
  /** How many wait for review. */
  count: number;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const { matchAgain, busy } = useMatchAgain(libraryId, () => onOpenChange(false));
  return (
    <Confirm
      open={open}
      onOpenChange={onOpenChange}
      title={`Match ${albums(count)} again?`}
      description={
        `Every Found album waiting for review forgets its suggestions and is matched again, against the Releases here ` +
        `and, where its Scan looked things up, on MusicBrainz and Discogs. A Release or Copy you chose for one ` +
        `stays chosen. Until it is matched again a Found album can't be confirmed: looking up takes about a second for each.`
      }
      action="Match all again"
      cancel="Cancel"
      busy={busy}
      onConfirm={() => matchAgain()}
    />
  );
}
