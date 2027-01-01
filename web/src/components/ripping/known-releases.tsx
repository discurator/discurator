// "Already in Discurator" (#432): the Releases here that an unknown disc may
// be, each with why and its Copies that have the disc's Disc, side by side
// with what MusicBrainz says, so the User can tell another edition apart.
// A Medium learns its disc ID only when it is first ripped, so a Release that
// came from elsewhere (0.11's migration, Discogs, typed in) isn't found by
// the disc ID; these are found by its barcode, catalogue number, Discogs link
// or name instead, or picked with "Find it in Discurator". Nothing is linked
// until the User picks a Copy and starts the Rip. Each Release also offers
// a new Copy of it (#440): for a second copy, or one whose Copies the User
// may only see, so that ripping it never makes a second Release.

import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { Badge, Button, ComparedField, Comparison, ObjectLine, RadioCards, Row, SearchMenu, Stack, Text } from "kumimono";
import { Search } from "lucide-react";
import { useDeferredValue, useState } from "react";

import type { Copy, DiscSuggestionEvidence, MusicBrainzReleaseSummary, ReleaseSummary } from "@/client";
import { listReleasesOptions } from "@/client/@tanstack/react-query.gen";
import { code, FactsLine } from "@/components/catalogue/facts";
import { pathText, useCollections, useLocations } from "@/lib/catalogue";

/** A new Copy of the Release with this id. */
export type NewCopyOf = `new-${number}`;

/** A Copy already here, a new Copy of a Release here, or a new Release and Copy. */
export type Which = number | NewCopyOf | "new";

/** The Release a new Copy is made of, when `which` is one. */
export const newCopyOf = (which: Which): number | undefined =>
  typeof which === "string" && which !== "new" ? Number(which.slice(4)) : undefined;

const parseWhich = (value: string): Which =>
  value === "new" ? "new" : value.startsWith("new-") ? (value as NewCopyOf) : Number(value);

/** Whether a new Copy of `release` has the disc's Disc. */
export const hasDisc = (release: ReleaseSummary, position: number) => release.medium_count >= position;

/** Why a Release is offered: the server's evidence, or how the User found it. */
export type Why = DiscSuggestionEvidence | "linked" | "discogs_pick" | "searched";

/** A Release here the disc may be, and its Copies with the disc's Disc that the User may rip into. */
export type Known = {
  release: ReleaseSummary;
  why: Why[];
  copies: Copy[];
};

const whyText: Record<Why, string> = {
  linked: "Linked to this MusicBrainz release",
  discogs_pick: "Linked to the Discogs release you picked",
  discogs_link: "Linked to a Discogs release with this barcode",
  barcode: "Same barcode",
  catalogue_number: "Same catalogue number",
  name: "Same artist, title and Tracks",
  searched: "Found by you",
};

/** Whether `why` is enough to pick the Release's Copy without asking: a name alone isn't. */
export const isStrong = (why: Why) => why !== "name" && why !== "searched";

export function KnownReleases({
  known,
  musicbrainz,
  value,
  onChange,
  position,
  newLabel,
}: {
  known: Known[];
  musicbrainz: MusicBrainzReleaseSummary;
  value: Which;
  onChange: (which: Which) => void;
  position: number;
  /** What a new Release and Copy means here, when there is that choice. */
  newLabel?: string;
}) {
  const collections = useCollections();
  const locations = useLocations();
  const copyLabel = (copy: Copy) => {
    const location = copy.location_id == null ? undefined : locations.byId.get(copy.location_id);
    return [
      collections.byId.get(copy.collection_id)?.name ?? "A Collection",
      location && pathText(location),
      `Disc ${position}`,
    ]
      .filter(Boolean)
      .join(" · ");
  };
  return (
    <Stack>
      {known.map(({ release, why, copies }) => (
        <Stack key={release.id} gap="related">
          <ObjectLine
            title={release.title.display.value}
            badges={why.map((w) => (
              <Badge key={w} tone={isStrong(w) ? "info" : "neutral"}>
                {whyText[w]}
              </Badge>
            ))}
            description={release.artist_credit.display}
          />
          <Editions musicbrainz={musicbrainz} release={release} />
          {copies.length === 0 && (
            <Text size="small" muted>
              No Copy of it that you may change has a Disc {position}.
            </Text>
          )}
        </Stack>
      ))}
      <RadioCards
        label="Already in Discurator. Is it one of these Copies?"
        value={String(value)}
        onValueChange={(v) => onChange(parseWhich(v))}
        options={[
          ...known.map(({ release, copies }) => ({
            // Two editions may share their title.
            label: [
              release.title.display.value,
              ...(known.length > 1 ? [release.date?.slice(0, 4), release.catalogue_number] : []),
            ]
              .filter(Boolean)
              .join(" · "),
            options: [
              ...copies.map((copy) => ({ value: String(copy.id), label: copyLabel(copy) })),
              {
                value: `new-${release.id}`,
                label: "A new Copy of this Release",
                unavailable: hasDisc(release, position) ? undefined : `It has no Disc ${position}.`,
              },
            ],
          })),
          ...(newLabel ? [{ options: [{ value: "new", label: newLabel }] }] : []),
        ]}
      />
    </Stack>
  );
}

const same = (v: string | undefined) => v;
const digits = (barcode: string | undefined) => barcode?.replace(/\D/g, "").replace(/^0+/, "") || undefined;
const fold = (text: string | undefined) =>
  text
    ?.normalize("NFKD")
    .replace(/[^\p{L}\p{N}]/gu, "")
    .toLowerCase() || undefined;

type Row = { name: string; theirs?: string; ours?: string; differs: boolean; mono?: boolean };

function row(
  name: string,
  theirs: string | null | undefined,
  ours: string | null | undefined,
  key: (value: string | undefined) => string | undefined = same,
): Row {
  const t = theirs ?? undefined;
  const o = ours ?? undefined;
  return { name, theirs: t, ours: o, differs: t != null && o != null && key(t) !== key(o) };
}

/**
 * MusicBrainz's release and the Release here, side by side: the year,
 * country, catalogue number, barcode and Media, the values that differ
 * marked, so another edition shows.
 */
function Editions({ musicbrainz, release }: { musicbrainz: MusicBrainzReleaseSummary; release: ReleaseSummary }) {
  const rows = [
    row("Year", musicbrainz.date?.slice(0, 4), release.date?.slice(0, 4)),
    row("Country", musicbrainz.country, release.country),
    { ...row("Catalogue no.", musicbrainz.labels[0]?.catalogue_number, release.catalogue_number, fold), mono: true },
    { ...row("Barcode", musicbrainz.barcode, release.barcode, digits), mono: true },
    row("Media", String(musicbrainz.media.length), String(release.medium_count)),
  ].filter((r) => r.theirs != null || r.ours != null);
  return (
    <Comparison label={`${release.title.display.value} and MusicBrainz`} yours="In Discurator" theirs="MusicBrainz">
      {rows.map((r) => (
        <ComparedField key={r.name} label={r.name} yours={r.ours} theirs={r.theirs} differs={r.differs} mono={r.mono} />
      ))}
    </Comparison>
  );
}

/** "Find it in Discurator": a search over every Release, for when nothing is suggested. */
export function FindRelease({ onPick }: { onPick: (release: ReleaseSummary) => void }) {
  const [search, setSearch] = useState("");
  const q = useDeferredValue(search.trim());
  const releases = useQuery({
    ...listReleasesOptions({ query: { q: q || undefined, limit: 20 } }),
    enabled: q.length > 0,
    placeholderData: keepPreviousData,
  });
  const found = q.length > 0 ? (releases.data?.releases ?? []) : [];
  return (
    <Row>
      <SearchMenu
        trigger={
          <Button size="sm" icon={Search}>
            Find it in Discurator
          </Button>
        }
        label="Find it in Discurator"
        placeholder="Title, artist, catalogue number…"
        query={search}
        onQueryChange={setSearch}
        narrow={false}
        groups={[
          {
            items: found.map((release) => ({
              value: String(release.id),
              label: release.title.display.value,
              detail: (
                <FactsLine
                  parts={[release.artist_credit.display, release.date?.slice(0, 4), code(release.catalogue_number)]}
                />
              ),
              onSelect: () => onPick(release),
            })),
          },
        ]}
        empty={q.length === 0 ? "Search every Release." : releases.isFetching ? "Searching…" : "No Release matches."}
      />
    </Row>
  );
}
