// "Merge into another Artist…" (#398), from the Artist page's More menu:
// pick the Artist to keep, see what the merge will do (a dry run of
// `POST /api/artists/{id}/merge`), pick whose ID to keep where both have
// one from a source, then merge. The page then goes to the kept Artist.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { Button, Code, Dialog, Field, Notice, RadioGroup, Stack, Text, toast } from "kumimono";
import { GitMerge } from "lucide-react";
import { Fragment, useEffect, useState } from "react";

import { type Artist, type ArtistMerge, type LinkMerge, mergeArtist, type Side } from "@/client";
import { getArtistOptions, getArtistQueryKey } from "@/client/@tanstack/react-query.gen";
import { ArtistPicker } from "@/components/release/credit";
import { errorMessage, formatNumber } from "@/lib/format";
import { rememberMerge } from "@/lib/merged-artists";
import { isStale } from "@/lib/revision";
import { on } from "@/live/invalidations";
import { keepAnswer } from "@/live/stale";

function count(n: number, one: string, many: string): string {
  return `${formatNumber(n)} ${n === 1 ? one : many}`;
}

type Choices = { musicbrainz_id?: Side; discogs_id?: Side };

export function MergeDialog({
  artist,
  open,
  onOpenChange,
}: {
  artist: Artist;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const [picked, setPicked] = useState<Artist | null>(null);
  const [choices, setChoices] = useState<Choices>({});
  useEffect(() => {
    if (!open) {
      setPicked(null);
      setChoices({});
    }
  }, [open]);
  // The kept Artist as it is now, kept current by live updates, for its revision.
  const kept = useQuery({ ...getArtistOptions({ path: { id: picked?.id ?? 0 } }), enabled: !!picked });
  const into = kept.data;
  const preview = useQuery({
    queryKey: ["artistMergePreview", artist.id, artist.revision, into?.id, into?.revision],
    queryFn: async () =>
      (
        await mergeArtist({
          path: { id: artist.id },
          body: { into: into!.id, revision: artist.revision, into_revision: into!.revision, dry_run: true },
          throwOnError: true,
        })
      ).data,
    enabled: open && !!into,
    retry: false,
  });

  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const merge = useMutation({
    mutationFn: async () =>
      (
        await mergeArtist({
          path: { id: artist.id },
          body: { into: into!.id, revision: artist.revision, into_revision: into!.revision, ...choices },
          throwOnError: true,
        })
      ).data,
    onSuccess: (done) => {
      rememberMerge(artist.id, done.artist.id);
      keepAnswer(queryClient, getArtistQueryKey({ path: { id: done.artist.id } }), done.artist);
      for (const id of ["listArtists", "artistSummary", "listReleases", "getRelease", "listCopies"] as const) {
        void queryClient.invalidateQueries({ queryKey: on(id) });
      }
      toast.success(`Merged ${artist.name.display.value} into ${done.artist.name.display.value}`);
      onOpenChange(false);
      void navigate({ to: "/artists/$id", params: { id: done.artist.id }, ignoreBlocker: true });
    },
  });

  const result = preview.data;
  const unpicked =
    !!result &&
    ((result.musicbrainz_id === "clash" && !choices.musicbrainz_id) ||
      (result.discogs_id === "clash" && !choices.discogs_id));
  const error = merge.error ?? preview.error;

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => !merge.isPending && onOpenChange(next)}
      title={`Merge ${artist.name.display.value} into another Artist`}
      description={`For two Artists that are the same. Its Releases and Tracks will credit the Artist you keep, which gets its links, and ${artist.name.display.value} is deleted.`}
      action={
        <Button
          icon={GitMerge}
          variant="danger"
          disabled={!result || !into || unpicked}
          busy={merge.isPending}
          onClick={() => merge.mutate()}
        >
          {into ? `Merge into ${into.name.display.value}` : "Merge"}
        </Button>
      }
      notice={
        error && (
          <Notice tone="danger">
            {isStale(error)
              ? "One of the two Artists was changed meanwhile. Look at it again, then merge."
              : errorMessage(error)}
          </Notice>
        )
      }
    >
      <Stack>
        <Field label="Artist to keep">
          <ArtistPicker
            value={picked}
            onChange={(next) => {
              setPicked(next);
              setChoices({});
              merge.reset();
            }}
            exclude={artist.id}
            canCreate={false}
            label="Artist to keep"
          />
        </Field>
        {picked && (preview.isPending || kept.isPending) && !error && <Text muted>Working out what changes…</Text>}
        {result && into && (
          <Summary result={result} merged={artist} kept={into} choices={choices} onChoices={setChoices} />
        )}
      </Stack>
    </Dialog>
  );
}

function Summary({
  result,
  merged,
  kept,
  choices,
  onChoices,
}: {
  result: ArtistMerge;
  merged: Artist;
  kept: Artist;
  choices: Choices;
  onChoices: (choices: Choices) => void;
}) {
  const mergedName = merged.name.display.value;
  const keptName = kept.name.display.value;
  const credits =
    result.releases + result.tracks === 0
      ? `Nothing credits ${mergedName}.`
      : `${[
          result.releases > 0 && count(result.releases, "Release", "Releases"),
          result.tracks > 0 && count(result.tracks, "Track", "Tracks"),
        ]
          .filter(Boolean)
          .join(" and ")} credit${result.releases + result.tracks === 1 ? "s" : ""} ${mergedName}. ` +
        `They'll credit ${keptName}` +
        (result.credited_names > 0 ? `, still reading “${merged.name.original}”.` : ".");
  return (
    <>
      <Text>{credits}</Text>
      <LinkLine
        source="MusicBrainz"
        merge={result.musicbrainz_id}
        mergedId={merged.musicbrainz_id}
        keptId={kept.musicbrainz_id}
        mergedName={mergedName}
        keptName={keptName}
        choice={choices.musicbrainz_id}
        onChoice={(side) => onChoices({ ...choices, musicbrainz_id: side })}
      />
      <LinkLine
        source="Discogs"
        merge={result.discogs_id}
        mergedId={merged.discogs_id == null ? null : String(merged.discogs_id)}
        keptId={kept.discogs_id == null ? null : String(kept.discogs_id)}
        mergedName={mergedName}
        keptName={keptName}
        choice={choices.discogs_id}
        onChoice={(side) => onChoices({ ...choices, discogs_id: side })}
      />
      {result.variants_added.length > 0 && (
        <Text>
          {keptName} gains {result.variants_added.length === 1 ? "a Variant" : "Variants"}:{" "}
          {result.variants_added.map((variant, i) => (
            <Fragment key={variant.tag}>
              {i > 0 && ", "}
              {variant.value} <Code>{variant.tag}</Code>
            </Fragment>
          ))}
        </Text>
      )}
    </>
  );
}

function LinkLine({
  source,
  merge,
  mergedId,
  keptId,
  mergedName,
  keptName,
  choice,
  onChoice,
}: {
  source: string;
  merge: LinkMerge;
  mergedId?: string | null;
  keptId?: string | null;
  mergedName: string;
  keptName: string;
  choice?: Side;
  onChoice: (side: Side) => void;
}) {
  if (merge === "none") return null;
  if (merge === "moved") {
    return (
      <Text>
        Its {source} ID <Code>{mergedId}</Code> moves to {keptName}.
      </Text>
    );
  }
  if (merge === "kept") {
    return (
      <Text muted>
        {keptName} keeps its {source} ID <Code>{keptId}</Code>.
      </Text>
    );
  }
  return (
    <RadioGroup
      label={`${source} ID to keep`}
      hint={`Both have a ${source} ID. Which one to keep?`}
      value={choice}
      onValueChange={(side) => onChoice(side as Side)}
      options={(
        [
          ["kept", keptName, keptId],
          ["merged", mergedName, mergedId],
        ] as const
      ).map(([side, name, id]) => ({
        value: side,
        label: (
          <>
            {name}'s <Code>{id}</Code>
          </>
        ),
      }))}
    />
  );
}
