// A Collection's Discogs pushes that need a look ("Collection · Discogs:
// needs a look, condition options"): those that failed, so Discogs wasn't
// changed, each with what it was, why, and Retry; and those done with
// problems, where the rest was pushed, each naming the field and linking to
// the fix. Removals of deleted Copies' items are only here, since they have
// no Copy to show them on. `discogs_push_changed` refetches both lists.

import { useMutation, useQueries, useQuery, useQueryClient } from "@tanstack/react-query";
import { Badge, Button, Card, ItemRow, ItemRowGroup, ItemRows, Text, toast } from "kumimono";
import { ClipboardCheck, Flag, LibraryBig, TriangleAlert, X } from "lucide-react";
import { useState } from "react";

import { type Collection, type DiscogsPush, retryDiscogsPush } from "@/client";
import {
  getCopyOptions,
  listDiscogsPushesOptions,
  retryDiscogsPushMutation,
} from "@/client/@tanstack/react-query.gen";
import { useCopySheet } from "@/components/copy/open";
import { canEdit, pathText, useLocations } from "@/lib/catalogue";
import { useDiscogsPushes } from "@/lib/discogs-push";
import { day, errorMessage, sentence } from "@/lib/format";

/** The most of each list fetched at once; the header says how many there are in all. */
const shown = 200;

/** The Collection's failed pushes and those done with problems. */
export function useNeedsALook(collection: Collection) {
  const path = { id: collection.id };
  const linked = !!collection.discogs_username;
  const failed = useQuery({
    ...listDiscogsPushesOptions({ path, query: { state: "failed", limit: shown } }),
    enabled: linked,
  });
  const problems = useQuery({
    ...listDiscogsPushesOptions({ path, query: { state: "done", has_problems: true, limit: shown } }),
    enabled: linked,
  });
  return {
    failed: failed.data?.pushes ?? [],
    failedTotal: failed.data?.total ?? 0,
    problems: problems.data?.pushes ?? [],
    problemsTotal: problems.data?.total ?? 0,
  };
}

/**
 * Scroll to the Discogs tab's card titled `title`, once it's there: the tab
 * may only just have been opened. A Kit card takes no id.
 */
export function scrollToCard(title: string, tries = 60) {
  requestAnimationFrame(() => {
    const heading = [...document.querySelectorAll("h2")].find((h) => h.textContent === title);
    if (heading) heading.closest("section")?.scrollIntoView({ block: "center" });
    else if (tries > 0) scrollToCard(title, tries - 1);
  });
}

const conditionFields = new Set(["Media Condition", "Sleeve Condition"]);

export function NeedsALookCard({ collection }: { collection: Collection }) {
  const { failed, failedTotal, problems, problemsTotal } = useNeedsALook(collection);
  const copyIds = [...new Set([...failed, ...problems].flatMap((p) => (p.copy_id == null ? [] : [p.copy_id])))];
  const copies = useQueries({ queries: copyIds.map((id) => ({ ...getCopyOptions({ path: { id } }), retry: false })) });
  const copyOf = (id: number | null | undefined) => (id == null ? undefined : copies[copyIds.indexOf(id)]?.data);
  const queryClient = useQueryClient();
  const [retryingAll, setRetryingAll] = useState(false);
  // Retrying and mapping are edits: one the User may only see lists what
  // needs a look, with nothing to do about it (#416).
  const editable = canEdit(collection);
  const pushes = useDiscogsPushes() && editable;
  if (failedTotal + problemsTotal === 0) return null;

  const retryAll = async () => {
    setRetryingAll(true);
    let refused = 0;
    for (const push of failed) {
      try {
        await retryDiscogsPush({ path: { id: push.id }, throwOnError: true });
      } catch {
        refused += 1;
      }
    }
    setRetryingAll(false);
    void queryClient.invalidateQueries({ queryKey: [{ _id: "listDiscogsPushes" }] });
    if (refused > 0) toast.danger(`${refused} of ${failed.length} weren't retried`);
    else toast.success(failed.length === 1 ? "Retrying 1 push" : `Retrying ${failed.length} pushes`);
  };

  const hidden = failedTotal + problemsTotal > failed.length + problems.length;
  return (
    <Card
      icon={Flag}
      title="Needs a look"
      flush
      badges={<Badge tone="warning">{failedTotal + problemsTotal}</Badge>}
      actions={
        pushes && failed.length > 1 ? (
          <Button size="sm" icon="retry" busy={retryingAll} onClick={() => void retryAll()}>
            Retry {failed.length} failed
          </Button>
        ) : undefined
      }
      footer={
        <>
          {hidden && (
            <Text size="small" muted>
              The latest {shown} of each are shown.{editable && " Retry or fix them and the rest follow."}
            </Text>
          )}
          <Text size="small" muted>
            A push that's retried, or done without problems, leaves this list.
          </Text>
        </>
      }
    >
      <ItemRows label="Pushes that need a look">
        {failed.length > 0 && (
          <ItemRowGroup title="Failed · Discogs wasn't changed">
            {failed.map((push) => (
              <FailedRow key={push.id} push={push} copy={copyOf(push.copy_id)} editable={editable} />
            ))}
          </ItemRowGroup>
        )}
        {problems.length > 0 && (
          <ItemRowGroup title="Done with problems · the rest was pushed">
            {problems.map((push) => (
              <ProblemRow key={push.id} push={push} copy={copyOf(push.copy_id)} editable={editable} />
            ))}
          </ItemRowGroup>
        )}
      </ItemRows>
    </Card>
  );
}

type CopyLike = { id: number; release: { title: { display: { value: string } }; artist_credit: { display: string } }; location_id?: number | null };

/** The Copy's title, and opening its Sheet. */
function useCopyTitle(copy: CopyLike | undefined, push: DiscogsPush) {
  const sheet = useCopySheet();
  if (push.copy_id == null) return { title: "A deleted Copy" };
  const id = push.copy_id;
  return { title: copy?.release.title.display.value ?? `Copy ${id}`, onOpen: () => sheet.open(id) };
}

/** "Its Copy was deleted on 10 Nov 2026", "Its Copy moved to another Collection". */
function removalLine(push: DiscogsPush): string {
  const from = push.username ? ` (${push.username})` : "";
  return push.reason === "moved"
    ? `Its Copy moved to another Collection, so it leaves this account${from}`
    : `Its Copy was deleted on ${day(push.created_at)}${from}`;
}

function FailedRow({ push, copy, editable }: { push: DiscogsPush; copy: CopyLike | undefined; editable: boolean }) {
  const pushes = useDiscogsPushes() && editable;
  const locations = useLocations();
  const opens = useCopyTitle(copy, push);
  const retry = useMutation({
    ...retryDiscogsPushMutation(),
    onSuccess: () => toast.success("Retrying"),
    onError: (error) => toast.danger("It wasn't retried", { description: errorMessage(error) }),
  });
  const location = copy?.location_id == null ? undefined : locations.byId.get(copy.location_id);
  const removal = push.kind === "remove";
  return (
    <ItemRow
      icon={X}
      {...(removal ? { title: `Removal of item ${push.instance_id ?? "?"}` } : opens)}
      description={
        removal
          ? removalLine(push)
          : ["Update", copy?.release.artist_credit.display, location && pathText(location)].filter(Boolean).join(" · ")
      }
      action={
        pushes
          ? {
              label: "Retry",
              icon: "retry",
              onSelect: () => !retry.isPending && retry.mutate({ path: { id: push.id } }),
            }
          : undefined
      }
    >
      {push.error && <Text size="small">{sentence(push.error)}</Text>}
      <Text size="small" muted numbers>
        {push.attempts} {push.attempts === 1 ? "attempt" : "attempts"} · last {day(push.updated_at)}
      </Text>
    </ItemRow>
  );
}

function ProblemRow({ push, copy, editable }: { push: DiscogsPush; copy: CopyLike | undefined; editable: boolean }) {
  const opens = useCopyTitle(copy, push);
  const condition = editable && push.problems.some((p) => conditionFields.has(p.field));
  return (
    <ItemRow
      icon={TriangleAlert}
      {...opens}
      action={
        condition
          ? { label: "Map options", icon: ClipboardCheck, onSelect: () => scrollToCard("Condition options") }
          : opens.onOpen && { label: "Open Copy", icon: LibraryBig, onSelect: opens.onOpen }
      }
    >
      {push.problems.map((problem) => (
        <Text key={`${problem.field}-${problem.message}`} size="small">
          {problem.field}: {problem.message}
        </Text>
      ))}
    </ItemRow>
  );
}
