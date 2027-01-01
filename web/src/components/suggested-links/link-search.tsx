// The Link search (#700; design: "A Link search running"): one at a time
// for the household. Its card on the Suggested links page (running, or why
// it stopped, with Carry on), the line about the last one, and its task in
// the status bar. All from `GET /api/link-search`, which
// `link_search_changed` keeps current (`live/invalidations.ts`).

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Button, Card, ProgressBar, Stat, Stats, Text, TextButton, toast } from "kumimono";
import { CircleAlert, Link2 } from "lucide-react";

import type { LinkSearch } from "@/client";
import {
  cancelLinkSearchMutation,
  getLinkSearchOptions,
  getLinkSearchQueryKey,
  resumeLinkSearchMutation,
} from "@/client/@tanstack/react-query.gen";
import type { StatusTask } from "@/components/status-bar/tasks";
import { errorMessage, sentence } from "@/lib/format";
import { stoppedInline } from "@/lib/stopped";
import { useUserNames } from "@/lib/user-names";

import { at, count, duration, n } from "./text";

export function useLinkSearch() {
  return useQuery(getLinkSearchOptions());
}

/** "1,198 Releases and 186 Artists". */
export function covers(search: LinkSearch): string {
  const parts = [
    search.releases ? count(search.releases, "Release", "Releases") : null,
    search.artists ? count(search.artists, "Artist", "Artists") : null,
  ].filter(Boolean);
  return parts.length ? parts.join(" and ") : "nothing";
}

function lookingIn(search: LinkSearch): string {
  return search.source === "either"
    ? "looking in whichever source each is missing"
    : `looking in ${search.source === "musicbrainz" ? "MusicBrainz" : "Discogs"}`;
}

function useSearchActions() {
  const queryClient = useQueryClient();
  const refresh = () => void queryClient.invalidateQueries({ queryKey: getLinkSearchQueryKey() });
  const stop = useMutation({
    ...cancelLinkSearchMutation(),
    onSuccess: refresh,
    onError: (error) => toast.danger("The Link search didn't stop", { description: errorMessage(error) }),
  });
  const resume = useMutation({
    ...resumeLinkSearchMutation(),
    onSuccess: refresh,
    onError: (error) => toast.danger("Couldn't carry the search on", { description: errorMessage(error) }),
  });
  return { stop, resume };
}

function title(search: LinkSearch): string {
  switch (search.state) {
    case "running":
      return "Link search running";
    case "failed":
      return "The Link search failed";
    case "interrupted":
      return "The Link search was interrupted";
    case "cancelled":
      return `Link search ${stoppedInline(search.stopped_by)}`;
    case "finished":
      return "Link search finished";
  }
}

/**
 * On the page while a search runs, or when the last one stopped short
 * (failed, interrupted, stopped), with Carry on.
 */
export function LinkSearchCard({ search, onDidntAnswer }: { search: LinkSearch; onDidntAnswer?: () => void }) {
  const { stop, resume } = useSearchActions();
  const running = search.state === "running";
  const who = useUserNames().startedBy(search);
  if (search.state === "finished") return null;
  const started = at(search.started_at);
  const left = running && search.estimated_seconds_left ? `${duration(search.estimated_seconds_left)} left` : undefined;
  return (
    <Card
      title={title(search)}
      icon={running ? undefined : CircleAlert}
      description={[
        who ? `Started by ${who} ${started}` : `Started ${started}`,
        covers(search),
        lookingIn(search),
      ].join(" · ")}
      actions={
        running ? (
          <Button icon="stop" size="sm" disabled={stop.isPending} onClick={() => stop.mutate({})}>
            Stop Link search
          </Button>
        ) : (
          <Button icon="start" size="sm" variant="primary" disabled={resume.isPending} onClick={() => resume.mutate({})}>
            Carry on
          </Button>
        )
      }
    >
      {!running && search.error && (
        <Text size="small" tone="warning">
          {sentence(search.error)}
        </Text>
      )}
      <ProgressBar
        label="Searched"
        value={search.total ? search.searched / search.total : 0}
        amount={`${n(search.searched)} of ${n(search.total)}`}
        note={left}
      />
      <Stats>
        <Stat label="Strong" value={n(search.strong)} />
        <Stat label="Good" value={n(search.good)} />
        <Stat label="Weak" value={n(search.weak)} />
        <Stat label="Found nothing" value={n(search.nothing)} />
        <Stat label="Didn't answer" value={n(search.failed)} />
      </Stats>
      {search.failed > 0 && onDidntAnswer && (
        <Text size="small" muted>
          {n(search.failed)} didn't answer: <TextButton onClick={onDidntAnswer}>see which</TextButton>
        </Text>
      )}
      {running && (
        <Text size="small" muted>
          What it finds appears below as it goes, and can be linked now. It stops after the one it's on, and what it
          found stays.
        </Text>
      )}
    </Card>
  );
}

/** "Last Link search finished today at 16:40, started by Sam · …", or the one before a running one. */
export function LastSearchLine({ search }: { search: LinkSearch }) {
  const who = useUserNames().startedBy(search);
  if (search.state === "running") return null;
  return (
    <Text size="small" muted numbers>
      {[
        `Last Link search ${search.state === "finished" ? "finished" : "stopped"} ${at(search.finished_at ?? search.started_at)}${
          who ? `, started by ${who}` : ""
        }`,
        `${covers(search)} searched`,
        `${n(search.nothing)} found nothing`,
        search.failed ? `${n(search.failed)} didn't answer` : null,
      ]
        .filter(Boolean)
        .join(" · ")}
    </Text>
  );
}

/** The status bar's task while a Link search runs. */
export function useLinkSearchTasks(): StatusTask[] {
  const search = useLinkSearch().data?.search;
  const { startedBy } = useUserNames();
  if (!search || search.state !== "running") return [];
  const found = search.strong + search.good + search.weak;
  const who = startedBy(search);
  return [
    {
      id: "link-search",
      kind: "job",
      label: `Link search · ${covers(search)}`,
      context: [
        who ? `Started by ${who}` : null,
        `${n(search.searched)} of ${n(search.total)}`,
        `${n(found)} found`,
        search.failed ? `${n(search.failed)} didn't answer` : null,
      ]
        .filter(Boolean)
        .join(" · "),
      state: "running",
      progress: search.total ? search.searched / search.total : undefined,
      action: { label: "Open", icon: Link2, href: "/suggested-links" },
    },
  ];
}

/** "Sam's Link search is running: 412 of 1,384 searched, about 1 h 40 min left." */
export function runningLine(search: LinkSearch, who: string | undefined): string {
  return `${who ? `${who}'s` : "A"} Link search is running: ${n(search.searched)} of ${n(
    search.total,
  )} searched${search.estimated_seconds_left ? `, ${duration(search.estimated_seconds_left)} left` : ""}.`;
}
