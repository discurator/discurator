// The latest Fill-in pull (#877; design "Fill-in pull · running" and "the
// result, and Undo"): its card on the list it was started from (running
// with Stop, stopped with Carry on, finished with its counts by field
// and Undo…) and its task in the status bar. All from `GET
// /api/fill-in-pull`, which `fill_in_pull_changed` keeps current
// (`live/invalidations.ts`).

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import {
  Button,
  Card,
  Dialog,
  Fact,
  Facts,
  IconButton,
  ItemRow,
  ItemRows,
  ProgressBar,
  Row,
  Stack,
  Stat,
  Stats,
  Strong,
  Subheading,
  Text,
  toast,
} from "kumimono";
import { CircleAlert, CircleCheck, DiscAlbum, History, List, MicVocal, X } from "lucide-react";
import { useState } from "react";

import type { FillInFieldResult, FillInInput, FillInItem, FillInPull } from "@/client";
import {
  cancelFillInPullMutation,
  getChangeSetOptions,
  getFillInPullOptions,
  getFillInPullQueryKey,
  resumeFillInPullMutation,
  startFillInPullMutation,
} from "@/client/@tanstack/react-query.gen";
import { HistoryNames } from "@/components/history/fields";
import { UndoDialog } from "@/components/history/undo";
import type { StatusTask } from "@/components/status-bar/tasks";
import { at, count, n, sentence } from "@/components/suggested-links/text";
import { clock, errorMessage } from "@/lib/format";
import { stoppedInline } from "@/lib/stopped";
import { useUserNames } from "@/lib/user-names";

import { type FillInList, fieldList, fieldName, fieldsOf, listOf, objectWords } from "./fields";

/** Whether the run combined `field`, rather than filled it. */
function combined(pull: FillInPull, field: string): boolean {
  return (pull.release_fields as Record<string, string> | undefined)?.[field] === "combine";
}

const sourceNames: Record<string, string> = { musicbrainz: "MusicBrainz", discogs: "Discogs" };

/** Where the run filled `field` from, for people: a source, or both. */
function sourceOf(pull: FillInPull, field: string): string {
  const pick =
    (pull.release_fields as Record<string, string> | undefined)?.[field] ??
    (pull.artist_fields as Record<string, string> | undefined)?.[field];
  return pick ? (sourceNames[pick] ?? "either source") : "the source";
}

/**
 * Why the rest of a field's objects weren't filled, as the design's line
 * says it (#946): "512 left empty: neither source said", "66 had one
 * already: left alone", and for a combined list the entries it gained.
 */
function fieldNote(pull: FillInPull, r: FillInFieldResult): string {
  const both = combined(pull, r.field);
  const source = sourceOf(pull, r.field);
  return [
    both && r.entries > 0 && `${count(r.entries, "more entry", "more entries")} in all`,
    r.had_value > 0 && (both ? `${n(r.had_value)} had them all already` : `${n(r.had_value)} had one already: left alone`),
    r.source_empty > 0 &&
      `${n(r.source_empty)} left empty: ${both ? "neither source said" : `${source} didn't say`}`,
    r.not_linked > 0 && `${n(r.not_linked)} not linked to ${both ? "either source" : source}`,
    r.no_snapshot > 0 && `${n(r.no_snapshot)} without a Snapshot`,
  ]
    .filter(Boolean)
    .join(" · ");
}

export function useFillInPull(): FillInPull | null | undefined {
  return useQuery(getFillInPullOptions()).data?.pull;
}

function useRefresh() {
  const queryClient = useQueryClient();
  return () => void queryClient.invalidateQueries({ queryKey: getFillInPullQueryKey() });
}

function useStopFillIn() {
  const refresh = useRefresh();
  return useMutation({
    ...cancelFillInPullMutation(),
    onSuccess: refresh,
    onError: (error) => toast.danger("The Fill-in pull didn't stop", { description: errorMessage(error) }),
  });
}

/** "1,206 Releases". */
function over(pull: FillInPull): string {
  const w = objectWords[listOf(pull)];
  return count(pull.total, w.one, w.many);
}

/** "Alex's", of who started it. */
function whose(who: string | undefined): string {
  return who ? `${who}’s` : "A";
}

/** "today at 14:20". */
function time(iso: string): string {
  return at(iso);
}

/** The ones dismissed, by when they started: the finished card stays until closed. */
const dismissedKey = "fill-in-pull-dismissed";

function dismissedAt(): string | null {
  try {
    return localStorage.getItem(dismissedKey);
  } catch {
    return null;
  }
}

/**
 * On the Releases or Artists list (`list`): the latest Fill-in pull over
 * that list, while it runs and until its result is closed.
 */
export function FillInCard({ list }: { list: FillInList }) {
  const pull = useFillInPull();
  const [dismissed, setDismissed] = useState(dismissedAt);
  if (!pull || listOf(pull) !== list) return null;
  if (pull.state !== "running" && dismissed === pull.started_at) return null;
  const close = () => {
    try {
      localStorage.setItem(dismissedKey, pull.started_at);
    } catch {
      // Not kept: it shows again next time.
    }
    setDismissed(pull.started_at);
  };
  return <PullCard pull={pull} list={list} onClose={close} />;
}

function PullCard({ pull, list, onClose }: { pull: FillInPull; list: FillInList; onClose: () => void }) {
  const stop = useStopFillIn();
  const refresh = useRefresh();
  const resume = useMutation({
    ...resumeFillInPullMutation(),
    onSuccess: refresh,
    onError: (error) => toast.danger("Couldn't carry the Fill-in pull on", { description: errorMessage(error) }),
  });
  const [undoing, setUndoing] = useState(false);
  const [listing, setListing] = useState<"skipped" | "failed">();
  const running = pull.state === "running";
  const who = useUserNames().startedBy(pull);
  const w = objectWords[list];
  const title = {
    running: "Fill-in pull running",
    finished: "Fill-in pull finished",
    failed: "The Fill-in pull failed",
    interrupted: "The Fill-in pull was interrupted",
    cancelled: `Fill-in pull ${stoppedInline(pull.stopped_by)}`,
  }[pull.state];
  const line = running
    ? [
        who ? `Started by ${who} ${time(pull.started_at)}` : `Started ${time(pull.started_at)}`,
        over(pull),
        fieldList(list, fieldsOf(pull)),
      ]
    : [
        `${whose(who)}, ${clock(pull.started_at)}${pull.finished_at ? ` to ${clock(pull.finished_at)}` : ""}`,
        over(pull),
        pull.fetch_again ? "fetched again first" : "from the Snapshots kept",
      ];
  const failed = pull.items.filter((i) => i.outcome === "failed");
  return (
    <Card
      title={title}
      icon={pull.state === "finished" ? CircleCheck : running ? undefined : CircleAlert}
      description={line.join(" · ")}
      actions={!running && <IconButton icon={X} label="Close" size="sm" onClick={onClose} />}
    >
      {!running && pull.error && <Text tone="warning">{sentence(pull.error)}</Text>}
      {pull.state !== "finished" && (
        <ProgressBar
          label={running ? "Filling" : "Filled"}
          value={pull.total ? pull.done / pull.total : 0}
          amount={`${n(pull.done)} of ${n(pull.total)} ${w.many}`}
        />
      )}
      <Stats>
        <Stat value={n(pull.filled)} label={`${w.many} filled in`} />
        <Stat value={n(pull.unchanged)} label="Had nothing to fill" />
        <Stat value={n(pull.skipped)} label="Skipped" />
        <Stat value={n(pull.failed)} label="Failed" />
      </Stats>
      {!running && pull.field_results.length > 0 && (
        <Stack gap="related">
          <Subheading>By field</Subheading>
          <Facts>
            {pull.field_results.map((r) => (
              <Fact key={r.field} label={fieldName(list, r.field)}>
                <Row align="baseline">
                  <Strong>
                    {n(r.filled)} {combined(pull, r.field) ? "gained" : "filled"}
                  </Strong>
                  <Text size="small" muted>
                    {fieldNote(pull, r)}
                  </Text>
                </Row>
              </Fact>
            ))}
          </Facts>
        </Stack>
      )}
      {running && (
        <Text size="small" muted>
          You can keep working. {w.many} change as they’re filled; nothing you edit meanwhile is overwritten, since a
          field with a value is left alone.
        </Text>
      )}
      <Row>
        {running ? (
          <Button icon="stop" busy={stop.isPending} onClick={() => stop.mutate({})}>
            Stop Fill-in pull
          </Button>
        ) : (
          <>
            {pull.state !== "finished" && (
              <Button icon="start" busy={resume.isPending} onClick={() => resume.mutate({})}>
                Carry on
              </Button>
            )}
            {pull.change_set_id != null && <Button icon="undo" onClick={() => setUndoing(true)}>Undo…</Button>}
            {pull.change_set_id != null && (
              <Button icon={History} link={<Link to="/recent-changes" search={{ set: pull.change_set_id }} />}>
                See it in Recent Changes
              </Button>
            )}
          </>
        )}
        {pull.skipped > 0 && (
          <Button icon={List} onClick={() => setListing("skipped")}>
            List the {n(pull.skipped)} skipped
          </Button>
        )}
        {pull.failed > 0 && (
          <Button icon={List} onClick={() => setListing("failed")}>
            List the {n(pull.failed)} failed
          </Button>
        )}
      </Row>
      {undoing && pull.change_set_id != null && (
        <FillInUndo id={pull.change_set_id} open={undoing} onOpenChange={setUndoing} />
      )}
      {listing && (
        <ItemsDialog
          pull={pull}
          outcome={listing}
          onOpenChange={(open) => !open && setListing(undefined)}
          retry={listing === "failed" && failed.length > 0}
        />
      )}
    </Card>
  );
}

/** Undo… as Recent Changes undoes the run's Change set: its preview keeps fields edited since. */
function FillInUndo({ id, open, onOpenChange }: { id: number; open: boolean; onOpenChange: (open: boolean) => void }) {
  const set = useQuery(getChangeSetOptions({ path: { id } }));
  if (!set.data) return null;
  return (
    <HistoryNames>
      <UndoDialog set={set.data} open={open} onOpenChange={onOpenChange} />
    </HistoryNames>
  );
}

/** The skipped or failed ones with why, and for the failed, Try those again. */
function ItemsDialog({
  pull,
  outcome,
  onOpenChange,
  retry,
}: {
  pull: FillInPull;
  outcome: "skipped" | "failed";
  onOpenChange: (open: boolean) => void;
  retry: boolean;
}) {
  const refresh = useRefresh();
  const items = pull.items.filter((i) => i.outcome === outcome);
  const total = outcome === "failed" ? pull.failed : pull.skipped;
  const list = listOf(pull);
  const w = objectWords[list];
  const again = useMutation({
    ...startFillInPullMutation(),
    onSuccess: () => {
      refresh();
      onOpenChange(false);
      toast.success("Fill-in pull started", { description: `Trying the ${count(items.length, w.one, w.many)} again.` });
    },
    onError: (error) => toast.danger("Couldn't start the Fill-in pull", { description: errorMessage(error) }),
  });
  const tryAgain = () => {
    const ids = items.map((i) => i.id);
    const body: FillInInput = {
      release_fields: pull.release_fields,
      artist_fields: pull.artist_fields,
      fetch_again: pull.fetch_again,
      ...(list === "releases" ? { releases: { ids } } : { artists: { ids } }),
    };
    again.mutate({ body });
  };
  return (
    <Dialog
      open
      onOpenChange={onOpenChange}
      title={`${count(total, w.one, w.many)} ${outcome}`}
      description={
        outcome === "failed"
          ? "The source didn't answer for these, or refused. Nothing of theirs was changed."
          : "Nothing was asked for these, so nothing of theirs was changed."
      }
      cancel="Close"
      action={
        retry && (
          <Button icon="retry" variant="primary" busy={again.isPending} disabled={pull.state === "running"} onClick={tryAgain}>
            Try those {n(items.length)} again
          </Button>
        )
      }
    >
      <Stack gap="related">
        <ItemRows label={`${w.many} ${outcome}`}>
          {items.map((item) => (
            <ListedItem key={`${item.kind}-${item.id}`} item={item} />
          ))}
        </ItemRows>
        {total > items.length && (
          <Text size="small" muted>
            and {n(total - items.length)} more
          </Text>
        )}
      </Stack>
    </Dialog>
  );
}

/** A listed one, named as the result names it (#946): no request of its own. */
function ListedItem({ item }: { item: FillInItem }) {
  const reason = item.reason ? sentence(item.reason) : undefined;
  if (!item.label) {
    const kind = item.kind === "release" ? "Release" : "Artist";
    return <ItemRow title={`${kind} ${item.id}, deleted since`} description={reason} />;
  }
  const title = item.label.title.display.value;
  if (item.kind !== "release") {
    return <ItemRow title={title} description={reason} link={<Link to="/artists/$id" params={{ id: item.id }} />} />;
  }
  return (
    <ItemRow
      title={title}
      description={[item.label.artist_credit?.display, reason].filter(Boolean).join(" · ")}
      link={<Link to="/releases/$id" params={{ id: item.id }} />}
    />
  );
}

/** The status bar's task while a Fill-in pull runs. */
export function useFillInTasks(): StatusTask[] {
  const pull = useFillInPull();
  const stop = useStopFillIn();
  const { startedBy } = useUserNames();
  if (!pull || pull.state !== "running") return [];
  const list = listOf(pull);
  const who = startedBy(pull);
  return [
    {
      id: "fill-in-pull",
      kind: "job",
      label: "Fill-in pull",
      context: [
        over(pull),
        `filling ${n(pull.done)} of ${n(pull.total)}`,
        who ? `started by ${who}` : null,
      ]
        .filter(Boolean)
        .join(" · "),
      state: "running",
      progress: pull.total ? pull.done / pull.total : undefined,
      action: stop.isPending
        ? { label: "Open", icon: list === "releases" ? DiscAlbum : MicVocal, href: list === "releases" ? "/releases" : "/artists" }
        : { label: "Stop", icon: "stop", onSelect: () => stop.mutate({}) },
    },
  ];
}

/** "Sam’s Fill-in pull over 340 Artists is running: 212 of 340." */
export function runningLine(pull: FillInPull, who: string | undefined): string {
  return `${whose(who)} Fill-in pull over ${over(pull)} is running: ${n(pull.done)} of ${n(pull.total)}.`;
}
