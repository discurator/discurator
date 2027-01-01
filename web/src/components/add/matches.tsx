// Picking what a Copy is a Copy of (design: "Add · 2 pick a match", "Add ·
// compare candidates"): the Releases already in Discurator first, then
// MusicBrainz's and Discogs' candidates, one of each to link both. Each
// source shows as soon as it answers; one that didn't says why, with a Retry
// that asks it alone (the "one source busy" state isn't drawn yet, #259).

import { Link } from "@tanstack/react-router";
import {
  Badge,
  EmptyLine,
  ItemRow,
  ItemRows,
  Notice,
  type PictureCardChoice,
  RadioCards,
  RetryButton,
  Row,
  Skeleton,
  Spinner,
  Stack,
  Subheading,
  Text,
  TextLink,
} from "kumimono";
import { Disc3, X } from "lucide-react";
import { useState } from "react";

import type { DiscogsReleaseSummary, KnownRelease, MusicBrainzReleaseSummary } from "@/client";
import { coverImage } from "@/components/browse/list-parts";
import { code, FactsLine } from "@/components/catalogue/facts";
import { yearOf } from "@/components/catalogue/names";
import { useCollections } from "@/lib/catalogue";
import { formatNumber } from "@/lib/format";
import { searchFor } from "@/lib/same-name";

import { type Lookup, type SourceAnswer, sourceNames } from "./lookup";

/** What has been picked: a Release already in Discurator, or a candidate of each source. */
export type Pick = {
  known?: KnownRelease;
  musicbrainz?: MusicBrainzReleaseSummary;
  discogs?: DiscogsReleaseSummary;
};

export function pickedAnything(pick: Pick): boolean {
  return !!(pick.known || pick.musicbrainz || pick.discogs);
}

/** "1 Copy, in Alex's Collection", "2 Copies, 1 in this Collection". */
function copiesLine(known: KnownRelease, collectionId: number | null, names: Map<number, string>): string {
  const n = known.copies.length;
  if (n === 0) return "No Copies yet";
  const here = known.copies.filter((c) => c.collection_id === collectionId).length;
  const where = [...new Set(known.copies.map((c) => c.collection_id))];
  const count = `${n} ${n === 1 ? "Copy" : "Copies"}`;
  if (here === n) return `${count}, in this Collection`;
  if (where.length === 1) return `${count}, in ${names.get(where[0]) ?? "another Collection"}`;
  return here ? `${count}, ${here} in this Collection` : `${count}, in ${where.length} Collections`;
}

/** A Release here as a row or card: its cover, title and facts, with how many Copies there are. */
function useKnownLines(collectionId: number | null) {
  const collections = useCollections();
  const names = new Map([...collections.byId].map(([id, c]) => [id, c.name]));
  return (k: KnownRelease) => ({
    picture: { image: coverImage(k.release.front_image), placeholder: Disc3 },
    title: k.release.title.display.value,
    description: (
      <FactsLine
        parts={[
          k.release.artist_credit.display,
          yearOf(k.release.date),
          k.release.country,
          code(k.release.catalogue_number),
          copiesLine(k, collectionId, names),
        ]}
      />
    ),
  });
}

function knownHint({ known, knownTotal }: Lookup, searched: boolean): string {
  if (knownTotal === 1) return "If yours isn't this one, pick it below to make a new Release.";
  const which = !searched
    ? `This barcode is on ${knownTotal} Releases here.`
    : knownTotal > known.length
      ? `The best ${known.length} of ${formatNumber(knownTotal)} Releases here that match.`
      : `${knownTotal} Releases here match.`;
  return `${which} Pick the one in your hand, or one below to make a new Release.`;
}

/** The Releases list, searched the same way, when it has more than are shown. */
function MoreKnown({ lookup, searched }: { lookup: Lookup; searched?: string }) {
  if (searched == null || lookup.knownTotal <= lookup.known.length) return null;
  return (
    <Text size="small">
      <TextLink link={<Link to="/releases" search={{ q: searchFor(searched) }} />}>
        All {formatNumber(lookup.knownTotal)} Releases matching “{searched}”
      </TextLink>
    </Text>
  );
}

/** While there are none to show: Discurator is still being asked, or why it couldn't be. */
function NoneKnown({ lookup }: { lookup: Lookup }) {
  if (lookup.knownPending) return <Skeleton />;
  if (!lookup.knownProblem) return null;
  return (
    <Notice tone="warning" actions={<RetryButton onClick={lookup.knownProblem.retry} label="Retry Discurator" />}>
      The Releases already in Discurator couldn't be searched: {lookup.knownProblem.message}.
    </Notice>
  );
}

/** What was looked up in Discurator, and what it's for. */
type KnownProps = {
  lookup: Lookup;
  /** The text searched for, unless it was a barcode. */
  searched?: string;
  collectionId: number | null;
};

/** "Already in Discurator": the Releases it may be, to pick one of. */
export function KnownReleases({
  lookup,
  searched,
  collectionId,
  picked,
  onPick,
}: KnownProps & {
  picked?: KnownRelease;
  onPick: (known: KnownRelease) => void;
}) {
  const lines = useKnownLines(collectionId);
  const { known } = lookup;
  if (known.length === 0) return <NoneKnown lookup={lookup} />;
  return (
    <Stack gap="related">
      <RadioCards
        label="Already in Discurator"
        hint={knownHint(lookup, searched != null)}
        value={picked && String(picked.release.id)}
        onValueChange={(id) => {
          const k = known.find((one) => String(one.release.id) === id);
          if (k) onPick(k);
        }}
        options={known.map((k) => {
          const { title, ...line } = lines(k);
          return { value: String(k.release.id), label: title, ...line };
        })}
      />
      <MoreKnown lookup={lookup} searched={searched} />
    </Stack>
  );
}

/** The same on a phone, where pressing one picks it and goes on. */
export function KnownRows({
  lookup,
  searched,
  collectionId,
  onOpen,
}: KnownProps & {
  onOpen: (known: KnownRelease) => void;
}) {
  const lines = useKnownLines(collectionId);
  const { known } = lookup;
  if (known.length === 0) return <NoneKnown lookup={lookup} />;
  return (
    <Stack gap="related">
      <Subheading level={2}>Already in Discurator</Subheading>
      <ItemRows label="Already in Discurator">
        {known.map((k) => (
          <ItemRow key={k.release.id} {...lines(k)} onOpen={() => onOpen(k)} />
        ))}
      </ItemRows>
      <Text size="small" muted>
        {knownHint(lookup, searched != null)}
      </Text>
      <MoreKnown lookup={lookup} searched={searched} />
    </Stack>
  );
}

/** The card for picking none of a source's releases. */
const none = "none";

/** A source's releases: its notice, or its candidates to pick one of. */
export function SourceColumn<T extends MusicBrainzReleaseSummary | DiscogsReleaseSummary>({
  answer,
  picked,
  onPick,
  collectionName,
  required = false,
  nothingLine,
}: {
  answer: SourceAnswer<T>;
  picked?: T;
  onPick: (candidate: T | undefined) => void;
  collectionName?: string;
  /** One is always picked, so there's no card for none. */
  required?: boolean;
  /** What to say when it has no candidates. */
  nothingLine: string;
}) {
  // Until someone says "none" themselves, nothing looks picked.
  const [refused, setRefused] = useState(false);
  const name = sourceNames[answer.source];
  const label = `${name} releases`;
  if (answer.pending || answer.problem || answer.candidates.length === 0) {
    return (
      <Stack gap="related">
        <Text strong>{label}</Text>
        {answer.pending ? (
          <>
            <Row>
              <Spinner />
              <Text size="small" muted>
                Asking {name}…
              </Text>
            </Row>
            <Skeleton />
          </>
        ) : answer.problem ? (
          <SourceNotice answer={answer} collectionName={collectionName} />
        ) : (
          <EmptyLine>{nothingLine}</EmptyLine>
        )}
      </Stack>
    );
  }
  const noneCard: PictureCardChoice = {
    value: none,
    label: answer.source === "musicbrainz" ? "None of these" : "Don't link it",
    picture: { placeholder: X },
  };
  return (
    <RadioCards
      label={`${label} · ${answer.candidates.length}`}
      value={picked ? String(picked.id) : refused ? none : undefined}
      onValueChange={(id) => {
        setRefused(id === none);
        // With none picked here, "none" leaves a Release already here picked.
        if (id !== none || picked) onPick(answer.candidates.find((c) => String(c.id) === id));
      }}
      options={[...answer.candidates.map(candidateCard), ...(required ? [] : [noneCard])]}
    />
  );
}

/** Why a source has no candidates, and what to do: Retry it, or link Discogs. */
export function SourceNotice({
  answer,
  collectionName,
}: {
  answer: SourceAnswer<unknown>;
  collectionName?: string;
}) {
  const name = sourceNames[answer.source];
  const problem = answer.problem;
  if (!problem) return null;
  if (problem.kind === "unlinked") {
    return (
      <Notice tone="warning">
        {collectionName ?? "This Collection"} isn't linked to a Discogs account, so Discogs wasn't searched. Link it in{" "}
        <TextLink link={<Link to="/collections" />}>Collections</TextLink> to pick a Discogs release too.
      </Notice>
    );
  }
  const line =
    problem.kind === "busy"
      ? `${name} is busy, so its releases aren't here. Try again in a minute.`
      : problem.kind === "timed_out"
        ? `${name} didn't answer in time, so its releases aren't here.`
        : `${name} couldn't be searched: ${problem.message}.`;
  return (
    <Notice
      tone="warning"
      actions={<RetryButton onClick={answer.retry} label={`Retry ${name}`} busy={answer.retrying} />}
    >
      {line}
    </Notice>
  );
}

function candidateCard(candidate: MusicBrainzReleaseSummary | DiscogsReleaseSummary): PictureCardChoice {
  const lines = "media" in candidate ? musicbrainzLines(candidate) : discogsLines(candidate);
  const thumbnail = "thumbnail" in candidate ? candidate.thumbnail : undefined;
  return {
    value: String(candidate.id),
    label: lines.title,
    description: <FactsLine parts={lines.facts} />,
    picture: { image: thumbnail ? { src: thumbnail } : undefined, placeholder: Disc3 },
    badge: candidate.release_id != null && <Badge>In Discurator</Badge>,
  };
}

function musicbrainzLines(c: MusicBrainzReleaseSummary) {
  const label = c.labels[0];
  const tracks = c.media.reduce((sum, m) => sum + (m.track_count ?? 0), 0);
  const formats = [...new Set(c.media.map((m) => m.format).filter(Boolean))];
  const media = c.media.length
    ? `${c.media.length} ${formats.length === 1 ? formats[0] : c.media.length === 1 ? "Medium" : "Media"} · ${tracks} ${tracks === 1 ? "Track" : "Tracks"}`
    : undefined;
  return {
    title: `${c.title} · ${c.artist}`,
    facts: [
      yearOf(c.date),
      c.country,
      label?.name,
      code(label?.catalogue_number),
      media,
      c.disambiguation,
      c.score != null && `score ${c.score}`,
    ],
  };
}

function discogsLines(c: DiscogsReleaseSummary) {
  return {
    title: c.title,
    facts: [c.year, c.country, c.labels[0], code(c.catalogue_number), c.formats.join(", ")],
  };
}
