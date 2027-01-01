// Browse › Artists › Suggested merges (#400): pairs of Artists the search
// found likely to be one performer, Confirmed (MusicBrainz ties their IDs)
// or Possible (the same name), each with the Artist to keep preselected.
// Merge one (`POST /api/artists/{id}/merge`), dismiss one, or merge every
// Confirmed pair at once (`POST /api/suggested-merges/merge`). Merging asks
// first (#1219). A dismissed pair is under Dismissed, with Bring back
// (#1237). An Administrator runs the search, which asks MusicBrainz at its
// pace; its progress comes live.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { createFileRoute, Link, useNavigate } from "@tanstack/react-router";
import {
  Button,
  Card,
  Code,
  Confirm,
  EmptyState,
  ItemRow,
  ItemRows,
  ListToolbar,
  NarrowPage,
  Notice,
  ObjectHeader,
  ProgressBar,
  QuickFilter,
  RadioCards,
  Row,
  Stack,
  Text,
  TextLink,
  Time,
  toast,
} from "kumimono";
import { CircleCheck, GitMerge, MicVocal, Search } from "lucide-react";
import { Fragment, type ReactNode, useState } from "react";

import {
  mergeArtist,
  type SuggestedMerge,
  type SuggestedMergeArtist,
  type SuggestedMergeKind,
  type SuggestedMergeSearch,
} from "@/client";
import {
  dismissSuggestedMergeMutation,
  listSuggestedMergesOptions,
  mergeSuggestedMergesMutation,
  searchSuggestedMergesMutation,
  undismissSuggestedMergeMutation,
} from "@/client/@tanstack/react-query.gen";
import { artistUrls } from "@/components/artist/input";
import { NoneMatch } from "@/components/browse/list-parts";
import { ErrorAlert, RowsSkeleton } from "@/components/states";
import { useIsAdmin } from "@/lib/admin";
import { useCapability } from "@/lib/capabilities";
import { errorMessage, formatNumber } from "@/lib/format";
import { rememberMerge } from "@/lib/merged-artists";
import { isStale } from "@/lib/revision";
import { on } from "@/live/invalidations";

export type MergesSearch = { view?: "dismissed"; kind?: SuggestedMergeKind };

const kinds: readonly SuggestedMergeKind[] = ["confirmed", "possible"];

function validateSearch(raw: Record<string, unknown>): MergesSearch {
  return {
    view: raw.view === "dismissed" ? "dismissed" : undefined,
    kind: kinds.find((kind) => kind === raw.kind),
  };
}

export const Route = createFileRoute("/_app/artists/suggested-merges")({
  staticData: { title: "Suggested merges", parent: { title: "Artists", to: "/artists" } },
  validateSearch,
  component: Page,
});

function count(n: number, one: string, many: string): string {
  return `${formatNumber(n)} ${n === 1 ? one : many}`;
}

function Page() {
  const admin = useIsAdmin();
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  // An older server has no list of the dismissed ones.
  const able = useCapability("dismissed_suggested_merges");
  const dismissed = able && search.view === "dismissed";
  const list = useQuery(listSuggestedMergesOptions());
  const dismissedList = useQuery({ ...listSuggestedMergesOptions({ query: { dismissed: true } }), enabled: dismissed });
  // The Artist to keep in each pair the User changed, by pair; the rest keep
  // the one suggested. Shared with "Merge N confirmed pairs".
  const [keeps, setKeeps] = useState<Record<number, number>>({});
  const merges = list.data?.merges ?? [];
  const confirmed = merges.filter((merge) => merge.kind === "confirmed");
  const dismissedCount = list.data?.dismissed ?? 0;
  const inView = dismissed ? dismissedList : list;
  const viewed = inView.data?.merges ?? [];
  const shown = search.kind ? viewed.filter((merge) => merge.kind === search.kind) : viewed;
  const kindCount = (kind: SuggestedMergeKind) => viewed.filter((merge) => merge.kind === kind).length;
  const setKind = (kind: SuggestedMergeKind | undefined) => void navigate({ search: (prev) => ({ ...prev, kind }) });
  const latest = list.data?.search ?? undefined;
  const running = latest?.state === "running";

  return (
    <NarrowPage>
      <ObjectHeader
        title="Suggested merges"
        summary={
          list.data && [
            count(merges.length, "pair", "pairs"),
            `${formatNumber(confirmed.length)} confirmed`,
            dismissedCount > 0 && `${formatNumber(dismissedCount)} dismissed`,
            latest?.finished_at && (
              <>
                searched <Time value={latest.finished_at} display="relative" />
              </>
            ),
          ]
        }
        actions={admin && <SearchButton running={running} />}
      />

      {latest && <SearchStatus search={latest} />}

      {list.data && (merges.length > 0 || dismissedCount > 0 || dismissed) && (
        <Stack>
          <ListToolbar
            quickFilter={
              able && (
                <QuickFilter
                  label="Suggested merges to show"
                  value={dismissed ? "dismissed" : "review"}
                  onValueChange={(view) =>
                    void navigate({ search: { view: view === "dismissed" ? "dismissed" : undefined } })
                  }
                  choices={[
                    { value: "review", label: "To review", count: merges.length },
                    { value: "dismissed", label: "Dismissed", count: dismissedCount },
                  ]}
                />
              )
            }
            filters={[
              {
                id: "kind",
                type: "single",
                label: "Kind",
                value: search.kind,
                onValueChange: (kind) => setKind(kind as SuggestedMergeKind | undefined),
                options: [
                  { value: "confirmed", label: "Confirmed", count: kindCount("confirmed") },
                  { value: "possible", label: "Possible", count: kindCount("possible") },
                ],
              },
            ]}
            onReset={() => setKind(undefined)}
          />
          {!dismissed && confirmed.length > 0 && (
            <Row>
              <MergeConfirmed merges={confirmed} keeps={keeps} />
            </Row>
          )}
          <Text size="small" muted>
            {dismissed
              ? "Each was dismissed as two different performers, and no search suggests it again. Bringing one back puts it in To review, where it can be merged."
              : "Confirmed: MusicBrainz ties one's MusicBrainz ID to the other's Discogs ID. Possible: their names are the same, ignoring case, accents, punctuation and a leading “The”. The Artist more Releases and Tracks credit is picked to keep."}
          </Text>
        </Stack>
      )}

      {inView.isError ? (
        <ErrorAlert title="Couldn't load the Suggested merges" onRetry={() => void inView.refetch()}>
          {errorMessage(inView.error)}
        </ErrorAlert>
      ) : !inView.data ? (
        <RowsSkeleton rows={4} />
      ) : viewed.length > 0 && shown.length === 0 ? (
        <NoneMatch what="Suggested merges" onReset={() => setKind(undefined)} />
      ) : shown.length > 0 ? (
        shown.map((merge) =>
          dismissed ? (
            <DismissedCard key={merge.id} merge={merge} />
          ) : (
            <PairCard
              key={merge.id}
              merge={merge}
              keep={keeps[merge.id] ?? merge.keep_id}
              onKeep={(keep) => setKeeps((prev) => ({ ...prev, [merge.id]: keep }))}
            />
          ),
        )
      ) : dismissed ? (
        <EmptyState icon={CircleCheck} title="Nothing dismissed">
          A pair you dismiss shows here, where you can bring it back.
        </EmptyState>
      ) : (
        <EmptyState icon={MicVocal} title={latest ? "No Suggested merges" : "No search yet"}>
          {latest
            ? "The last search found no Artists that look like one, besides any you dismissed."
            : admin
              ? "Find duplicates looks for Artists that are likely one: MusicBrainz ties their links together, or their names are the same."
              : "An Administrator can search for Artists that are likely one."}
        </EmptyState>
      )}
    </NarrowPage>
  );
}

function SearchButton({ running }: { running: boolean }) {
  const queryClient = useQueryClient();
  const start = useMutation({
    ...searchSuggestedMergesMutation(),
    onSuccess: () => void queryClient.invalidateQueries({ queryKey: on("listSuggestedMerges") }),
    onError: (error) => toast.danger(errorMessage(error)),
  });
  return (
    <Button variant="primary" icon={Search} busy={running || start.isPending} onClick={() => start.mutate({})}>
      {running ? "Searching…" : "Find duplicates"}
    </Button>
  );
}

function SearchStatus({ search }: { search: SuggestedMergeSearch }) {
  if (search.state === "running") {
    return search.to_ask > 0 ? (
      <ProgressBar
        label="Asking MusicBrainz about Artists with one link"
        value={search.asked / search.to_ask}
        amount={`${formatNumber(search.asked)} of ${formatNumber(search.to_ask)}`}
      />
    ) : (
      <ProgressBar label="Comparing names…" />
    );
  }
  if (search.state === "failed" || search.state === "interrupted" || search.failed > 0) {
    return (
      <Notice tone="warning">
        {search.state === "failed" || search.state === "interrupted"
          ? `The last search stopped: ${search.error ?? "it gave no reason"}. Run it again.`
          : `MusicBrainz couldn't be asked about ${count(search.failed, "Artist", "Artists")}, so some confirmed pairs may be missing. Run the search again later.`}
      </Notice>
    );
  }
  return null;
}

function MergeConfirmed({ merges, keeps }: { merges: SuggestedMerge[]; keeps: Record<number, number> }) {
  const [open, setOpen] = useState(false);
  const queryClient = useQueryClient();
  const merge = useMutation({
    ...mergeSuggestedMergesMutation(),
    onSuccess: ({ merged, skipped }) => {
      setOpen(false);
      for (const id of ["listSuggestedMerges", "listArtists", "artistSummary", "listReleases"] as const) {
        void queryClient.invalidateQueries({ queryKey: on(id) });
      }
      if (merged.length) toast.success(`Merged ${count(merged.length, "pair", "pairs")}`);
      if (skipped.length) {
        toast.warning(`${count(skipped.length, "pair", "pairs")} skipped`, {
          description: skipped.map((s) => s.reason).join("; "),
        });
      }
    },
    onError: (error) => toast.danger(errorMessage(error)),
  });
  const label = `Merge ${count(merges.length, "confirmed pair", "confirmed pairs")}`;
  return (
    <>
      <Button variant="danger-subtle" icon={GitMerge} onClick={() => setOpen(true)}>
        {label}
      </Button>
      <Confirm
        actionIcon={GitMerge}
        open={open}
        onOpenChange={(next) => !merge.isPending && setOpen(next)}
        title={`${label}?`}
        description="In each pair, the Artist not picked to keep merges into the one that is: its Releases and Tracks credit that one instead, still reading as before, and it takes the missing link. The merged Artists are deleted."
        action={label}
        cancel="Cancel"
        danger
        busy={merge.isPending}
        onConfirm={() =>
          merge.mutate({ body: { merges: merges.map((m) => ({ id: m.id, keep_id: keeps[m.id] ?? m.keep_id })) } })
        }
      />
    </>
  );
}

function PairCard({
  merge,
  keep,
  onKeep,
}: {
  merge: SuggestedMerge;
  keep: number;
  onKeep: (keep: number) => void;
}) {
  const [open, setOpen] = useState(false);
  const queryClient = useQueryClient();
  const kept = merge.artists.find((a) => a.artist.id === keep) ?? merge.artists[0];
  const other = merge.artists.find((a) => a.artist.id !== kept.artist.id) ?? merge.artists[1];
  const refresh = () => {
    for (const id of ["listSuggestedMerges", "listArtists", "artistSummary", "listReleases"] as const) {
      void queryClient.invalidateQueries({ queryKey: on(id) });
    }
  };
  const doMerge = useMutation({
    mutationFn: async () =>
      (
        await mergeArtist({
          path: { id: other.artist.id },
          body: { into: kept.artist.id, revision: other.artist.revision, into_revision: kept.artist.revision },
          throwOnError: true,
        })
      ).data,
    onSuccess: (done) => {
      setOpen(false);
      rememberMerge(other.artist.id, done.artist.id);
      refresh();
      toast.success(`Merged ${other.artist.name.display.value} into ${done.artist.name.display.value}`);
    },
  });
  const dismiss = useMutation({
    ...dismissSuggestedMergeMutation(),
    onSuccess: refresh,
    onError: (error) => toast.danger(errorMessage(error)),
  });
  const busy = doMerge.isPending || dismiss.isPending;
  return (
    <Card
      icon={GitMerge}
      title={merge.kind === "confirmed" ? "Confirmed" : "Possible"}
      description={merge.kind === "confirmed" ? "MusicBrainz ties their links together" : "The same name"}
    >
      <RadioCards
        label="Artist to keep"
        columns={2}
        value={String(keep)}
        onValueChange={(value) => onKeep(Number(value))}
        options={merge.artists.map((entry) => ({
          value: String(entry.artist.id),
          label: entry.artist.name.display.value,
          description: <About entry={entry} kept={entry.artist.id === keep} />,
        }))}
      />
      <Row>
        <Button variant="danger-subtle" icon={GitMerge} disabled={busy} onClick={() => setOpen(true)}>
          Merge into {kept.artist.name.display.value}
        </Button>
        <Button icon="close" disabled={busy} onClick={() => dismiss.mutate({ path: { id: merge.id } })}>
          Dismiss
        </Button>
      </Row>
      <Confirm
        actionIcon={GitMerge}
        open={open}
        onOpenChange={(next) => {
          if (doMerge.isPending) return;
          if (!next) doMerge.reset();
          setOpen(next);
        }}
        title={`Merge ${other.artist.name.display.value} into ${kept.artist.name.display.value}?`}
        description={`Its Releases and Tracks credit the Artist picked to keep instead, still reading as before, and that one takes any link it lacks. ${other.artist.name.display.value} is deleted.`}
        // Without the name, which the title has: a long one doesn't fit beside Cancel.
        action="Merge Artists"
        cancel="Cancel"
        danger
        busy={doMerge.isPending}
        notice={
          doMerge.error && (
            <Notice tone="danger">
              {isStale(doMerge.error)
                ? "One of the two Artists changed meanwhile. Run the search again."
                : errorMessage(doMerge.error)}
            </Notice>
          )
        }
        onConfirm={() => doMerge.mutate()}
      />
    </Card>
  );
}

/** A dismissed pair: which two Artists, when, and Bring back. It is merged from To review alone. */
function DismissedCard({ merge }: { merge: SuggestedMerge }) {
  const queryClient = useQueryClient();
  const bringBack = useMutation({
    ...undismissSuggestedMergeMutation(),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: on("listSuggestedMerges") });
      toast.success("Brought back");
    },
    onError: (error) => toast.danger("Couldn't bring it back", { description: errorMessage(error) }),
  });
  return (
    <Card
      flush
      icon={GitMerge}
      title={merge.kind === "confirmed" ? "Confirmed" : "Possible"}
      description={
        merge.dismissed_at && (
          <>
            Dismissed <Time value={merge.dismissed_at} display="relative" />
          </>
        )
      }
      actions={
        <Button icon="undo" busy={bringBack.isPending} onClick={() => bringBack.mutate({ path: { id: merge.id } })}>
          Bring back
        </Button>
      }
    >
      <ItemRows label="The two Artists">
        {merge.artists.map((entry) => (
          <ItemRow
            key={entry.artist.id}
            icon={MicVocal}
            title={entry.artist.name.display.value}
            description={<About entry={entry} />}
          />
        ))}
      </ItemRows>
    </Card>
  );
}

/** Under an Artist's name: the name's Original, what credits it, its links, and what the merge does to it (`kept`), if it can be merged. */
function About({ entry, kept }: { entry: SuggestedMergeArtist; kept?: boolean }) {
  const { artist } = entry;
  const parts: ReactNode[] = [
    kept != null && (kept ? "Kept" : "Merged into the other"),
    artist.name.display.tag && artist.name.original,
    count(entry.releases, "Release", "Releases"),
    count(entry.tracks, "Track", "Tracks"),
    artist.musicbrainz_id ? (
      <TextLink href={artistUrls.musicbrainz(artist.musicbrainz_id)}>
        MusicBrainz <Code>{artist.musicbrainz_id.slice(0, 8)}</Code>
      </TextLink>
    ) : (
      "No MusicBrainz"
    ),
    artist.discogs_id != null ? (
      <TextLink href={artistUrls.discogs(artist.discogs_id)}>
        Discogs <Code>{artist.discogs_id}</Code>
      </TextLink>
    ) : (
      "No Discogs"
    ),
    <TextLink link={<Link to="/artists/$id" params={{ id: artist.id }} />}>Open Artist</TextLink>,
  ].filter(Boolean);
  return parts.map((part, i) => (
    <Fragment key={i}>
      {i > 0 && " · "}
      {part}
    </Fragment>
  ));
}
