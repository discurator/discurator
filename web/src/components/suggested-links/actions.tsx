// Linking and dismissing Suggested links (#700), in one place: one, the
// picked ones, or every Strong one. Each says what it did in a toast with
// Undo: a link's Undo undoes its Change set, a dismissal's takes it back.
// A link says nothing was pulled, and leads to the Release's Sources, where
// Pull is. The lists refresh at once and again on the live events.

import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { toast, type ToastAction } from "kumimono";

import type { LinkResult, MetadataSource, SuggestedLink } from "@/client";
import {
  dismissSuggestedLinkMutation,
  getLinkSearchQueryKey,
  linkStrongSuggestedLinksMutation,
  linkSuggestedLinkMutation,
  listSuggestedLinksQueryKey,
  undoChangeSetMutation,
} from "@/client/@tanstack/react-query.gen";
import { errorMessage } from "@/lib/format";

import { n, objectName, sourceNames } from "./text";

export function useLinkActions() {
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const refresh = () => {
    void queryClient.invalidateQueries({ queryKey: listSuggestedLinksQueryKey().slice(0, 1) });
    void queryClient.invalidateQueries({ predicate: (q) => listsPredicate(q.queryKey) });
    void queryClient.invalidateQueries({ queryKey: getLinkSearchQueryKey() });
  };
  const undo = useMutation({
    ...undoChangeSetMutation(),
    onSuccess: () => {
      refresh();
      toast.success("Undone");
    },
    onError: (error) => toast.danger("Couldn't undo it", { description: errorMessage(error) }),
  });
  const offerUndo = (done: LinkResult): ToastAction | undefined =>
    done.change_set_id != null
      ? { label: "Undo", icon: "undo", onClick: () => undo.mutate({ path: { id: done.change_set_id! } }) }
      : undefined;
  const one = useMutation({
    ...linkSuggestedLinkMutation(),
    onError: (error) => toast.danger("Couldn't link it", { description: errorMessage(error) }),
  });
  const strong = useMutation({
    ...linkStrongSuggestedLinksMutation(),
    onError: (error) => toast.danger("Couldn't link them", { description: errorMessage(error) }),
  });
  const dismiss = useMutation({
    ...dismissSuggestedLinkMutation(),
    onError: (error) => toast.danger("Couldn't change it", { description: errorMessage(error) }),
  });

  /** A link's toast: what was linked, that nothing was pulled, Undo, and the way to Pull. */
  const linked = (link: SuggestedLink, done: LinkResult) => {
    refresh();
    const source = sourceNames[link.source];
    toast.success(`Linked ${objectName(link)} to ${source}`, {
      description:
        link.kind === "release" && link.release
          ? "Nothing was pulled: its fields are as they were. Pull from its Sources tab when you want to."
          : "Nothing was pulled: its name is as it was.",
      action: offerUndo(done),
      secondaryAction:
        link.kind === "release" && link.release
          ? {
              label: "Open Sources",
              icon: "show",
              onClick: () =>
                void navigate({ to: "/releases/$id", params: { id: link.release!.id }, search: { tab: "sources" } }),
            }
          : undefined,
    });
  };

  return {
    /** Link `link` to `externalId` (its preselected one when left out). */
    link: (link: SuggestedLink, externalId?: string, then?: () => void) =>
      one.mutate(
        {
          path: { id: link.id },
          body: { external_id: externalId ?? null },
          headers: { "If-Match": `"${link.revision}"` },
        },
        {
          onSuccess: (done) => {
            linked(link, done);
            then?.();
          },
        },
      ),
    /** Every preselected Strong one the filters take. */
    linkStrong: (filter: { kind?: SuggestedLink["kind"]; source?: MetadataSource }, then?: (done: LinkResult) => void) =>
      strong.mutate(
        { body: filter },
        {
          onSuccess: (done) => {
            refresh();
            toast.success(`Linked ${n(done.linked.length)} strong ${done.linked.length === 1 ? "match" : "matches"}`, {
              description: done.skipped.length
                ? `${n(done.skipped.length)} skipped: ${done.skipped[0].reason}${done.skipped.length > 1 ? ", and more" : ""}. Nothing was pulled.`
                : "Nothing was pulled.",
              action: offerUndo(done),
            });
            then?.(done);
          },
        },
      ),
    /** Link each of `links` to its preselected candidate, one after another. */
    linkPicked: async (links: SuggestedLink[], then?: () => void) => {
      let done = 0;
      let failed = 0;
      for (const link of links.filter((l) => l.preselected)) {
        try {
          await one.mutateAsync({ path: { id: link.id }, body: {}, headers: { "If-Match": `"${link.revision}"` } });
          done += 1;
        } catch {
          failed += 1;
        }
      }
      refresh();
      toast.success(`Linked ${n(done)}`, {
        description: failed ? `${n(failed)} couldn't be linked: open them to see why. Nothing was pulled.` : "Nothing was pulled.",
      });
      then?.();
    },
    /** Dismiss `links` (no match on their source), or take that back; Undo does the other. */
    dismiss: async (links: SuggestedLink[], dismissed = true, then?: () => void) => {
      for (const link of links) {
        await dismiss.mutateAsync({ path: { id: link.id }, body: { dismissed } }).catch(() => undefined);
      }
      refresh();
      const what = links.length === 1 ? objectName(links[0]) : `${n(links.length)} Suggested links`;
      toast.success(dismissed ? `Dismissed ${what}` : `${what} back to review`, {
        description: dismissed ? "Later searches skip it unless told to include dismissed ones." : undefined,
        action: {
          label: "Undo",
          icon: "undo",
          onClick: () =>
            void Promise.all(
              links.map((link) => dismiss.mutateAsync({ path: { id: link.id }, body: { dismissed: !dismissed } })),
            ).then(refresh),
        },
      });
      then?.();
    },
    busy: one.isPending || strong.isPending || dismiss.isPending,
  };
}

/** The Releases' and Artists' lists and pages, which a link changes. */
function listsPredicate(key: readonly unknown[]): boolean {
  const id = (key[0] as { _id?: string } | undefined)?._id;
  return (
    id === "listReleases" ||
    id === "releaseSummary" ||
    id === "listArtists" ||
    id === "artistSummary" ||
    id === "getRelease" ||
    id === "getArtist"
  );
}
