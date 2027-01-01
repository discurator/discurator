// An unknown disc (design: "Ripping · unknown disc"): no Disc in Discurator
// has its disc ID, so the User picks what MusicBrainz says it is (and a
// Discogs release to link, found by the barcode), says which Copy is in the
// Drive, and the Rip starts. The Copy is one already there when the Release
// is, or a new one made with `POST /api/copies/add`, which also creates the
// Release from MusicBrainz. Starting the Rip teaches the Disc's Medium the
// disc ID, so the next disc like it matches by itself.
//
// The Release may be here without being linked to the MusicBrainz release
// (#432): the lookup suggests such Releases, the Discogs pick may be linked
// to one, and the User can search for it. Ripping into one of its Copies
// links it to the MusicBrainz release, the link alone; one linked to another
// MusicBrainz release keeps that link unless the User says otherwise. Each
// of them may instead get a new Copy (#440), linked by the same rules, so a
// second copy, or a Release whose Copies the User may only see, is ripped
// without making a second Release.

import { useQueries, useQuery, useQueryClient } from "@tanstack/react-query";
import { Button, CheckboxField, Code, Dialog, Field, FieldPair, Form, SectionHeading, Stack, Text, toast } from "kumimono";
import { Eject } from "lucide-react";
import { useId, useState } from "react";

import {
  addCopy,
  type Agent,
  type Condition,
  type Copy,
  type DiscogsReleaseSummary,
  type Drive,
  type MediaLibrary,
  type MusicBrainzDiscIdMatch,
  type MusicBrainzReleaseSummary,
  type Release,
  type ReleaseSummary,
  type RipSession,
  type SleeveCondition,
  startRip,
} from "@/client";
import {
  getReleaseOptions,
  listReleaseCopiesOptions,
  lookUpBarcodeOnDiscogsOptions,
} from "@/client/@tanstack/react-query.gen";
import { problemOf, type SourceAnswer } from "@/components/add/lookup";
import { SourceColumn } from "@/components/add/matches";
import { GradeSelect, TargetFields, useTarget } from "@/components/add/new-copy";
import { driveName } from "@/components/settings/drives";
import { canEdit, useCollections } from "@/lib/catalogue";
import { rippable } from "@/lib/formats";
import { errorMessage } from "@/lib/format";

import {
  FindRelease,
  hasDisc,
  isStrong,
  type Known,
  KnownReleases,
  newCopyOf,
  type Which,
  type Why,
} from "./known-releases";
import { LibraryField } from "./library-field";

export function UnknownDiscDialog({
  agent,
  drive,
  session,
  matches,
  libraries,
  onEject,
  onClose,
}: {
  agent: Agent;
  drive: Drive;
  session: RipSession;
  matches: MusicBrainzDiscIdMatch[];
  libraries: MediaLibrary[];
  onEject: () => void;
  onClose: () => void;
}) {
  const queryClient = useQueryClient();
  const collections = useCollections();
  const [target, setTarget] = useTarget();
  const [picked, setPicked] = useState<MusicBrainzReleaseSummary>(matches[0].release);
  const [discogs, setDiscogs] = useState<DiscogsReleaseSummary | undefined>();
  const [searched, setSearched] = useState<ReleaseSummary | undefined>();
  // The User's choice of Copy; until they make one, the default below.
  const [chosen, setWhich] = useState<Which | undefined>();
  const [relink, setRelink] = useState(false);
  const [media, setMedia] = useState<Condition | null>(null);
  const [sleeve, setSleeve] = useState<SleeveCondition | null>(null);
  const [chosenLibrary, setLibrary] = useState<number | undefined>();
  const [busy, setBusy] = useState(false);
  const form = useId();

  const match = matches.find((m) => m.release.id === picked.id) ?? matches[0];
  const position = match.medium_positions[0] ?? 1;
  const known = picked.release_id ?? undefined;
  const barcode = picked.barcode?.replace(/\D/g, "") || undefined;
  const discogsQuery = useQuery({
    ...lookUpBarcodeOnDiscogsOptions({
      path: { barcode: barcode ?? "" },
      query: { collection_id: target.collectionId ?? 0 },
    }),
    enabled: barcode != null && target.collectionId != null && known == null,
    retry: false,
    staleTime: 60_000,
  });

  // The Releases here the disc may be, in this order: the one linked to the
  // MusicBrainz release, the one linked to the Discogs pick, those linked to
  // Discogs' releases with the barcode, the server's suggestions, and one the
  // User found. Those that aren't suggestions bring their Copies with them.
  const suggestions = known == null ? match.suggestions : [];
  const extra: [number, Why][] = [];
  const offer = (id: number | null | undefined, why: Why) => {
    if (id != null && !extra.some(([e]) => e === id) && !suggestions.some((s) => s.release.id === id))
      extra.push([id, why]);
  };
  offer(known, "linked");
  offer(discogs?.release_id, "discogs_pick");
  for (const candidate of known == null ? (discogsQuery.data?.candidates ?? []) : [])
    offer(candidate.release_id, "discogs_link");
  offer(searched?.id, "searched");
  const extraCopies = useQueries({
    queries: extra.map(([id]) => listReleaseCopiesOptions({ path: { id } })),
  });
  // Each one's own summary, for one with no Copy to bring it.
  const extraReleases = useQueries({
    queries: extra.map(([id]) => ({ ...getReleaseOptions({ path: { id } }), select: summaryOf })),
  });
  const atPosition = (copies: Copy[]) =>
    copies.filter(
      (c) => c.discs.some((d) => d.position === position && rippable(d.format)) && canEdit(collections.byId.get(c.collection_id)),
    );
  const fromExtra: Known[] = extra.flatMap(([id, why], i): Known[] => {
    const copies = atPosition(extraCopies[i].data ?? []);
    const release =
      (id === searched?.id ? searched : undefined) ?? extraCopies[i].data?.[0]?.release ?? extraReleases[i].data;
    // Shown with no Copy to rip into as well: it can get a new one.
    if (!release) return [];
    return [{ release, why: [why], copies }];
  });
  const knownReleases: Known[] = [
    ...fromExtra.filter((k) => k.why[0] !== "searched"),
    ...suggestions.map((s) => ({ release: s.release, why: s.evidence, copies: atPosition(s.copies) })),
    ...fromExtra.filter((k) => k.why[0] === "searched"),
  ];
  // Picked by default: the Copy the User found (or a new Copy of the
  // Release they found, when it has none), or else the only Copy of the one
  // Release with the strongest evidence, when that is more than a name. Two
  // Releases equally likely are for the User to tell apart. Failing those,
  // a new Copy: of the linked Release when there is one, since a second
  // Release can't be linked to the same MusicBrainz release.
  const fallback: Which = known != null ? `new-${known}` : "new";
  const preferred = (): Which => {
    const found = knownReleases.find((k) => k.why[0] === "searched");
    if (found?.copies.length === 1) return found.copies[0].id;
    if (found?.copies.length === 0 && hasDisc(found.release, position)) return `new-${found.release.id}`;
    const strong = knownReleases.filter((k) => k.why[0] !== "searched" && isStrong(k.why[0]));
    const best = strong[0];
    if (!best || best.copies.length !== 1) return fallback;
    const rank = (k: Known) => ["linked", "discogs_pick", "discogs_link", "barcode", "catalogue_number"].indexOf(k.why[0]);
    if (strong.filter((k) => rank(k) === rank(best)).length > 1) return fallback;
    return best.copies[0].id;
  };
  const offered = knownReleases.flatMap((k) => k.copies);
  const chosenNewOf = chosen == null ? undefined : newCopyOf(chosen);
  const valid =
    chosen != null &&
    ((chosen === "new" && known == null) ||
      offered.some((c) => c.id === chosen) ||
      knownReleases.some((k) => k.release.id === chosenNewOf && hasDisc(k.release, position)));
  const which: Which = valid ? chosen : preferred();
  const chosenCopy = typeof which === "number" ? offered.find((c) => c.id === which) : undefined;
  // A new Copy of a Release here, rather than of a new Release.
  const newOf = newCopyOf(which);
  const newOfRelease = knownReleases.find((k) => k.release.id === newOf)?.release;
  // Ripping into a Release links it to the MusicBrainz release: one with no
  // link gets it; one linked to another keeps its own unless the User says.
  const theirLink = (chosenCopy?.release ?? newOfRelease)?.musicbrainz_id ?? undefined;
  const linkOther = theirLink != null && theirLink !== picked.id;

  const discogsAnswer: SourceAnswer<DiscogsReleaseSummary> = {
    source: "discogs",
    candidates: discogsQuery.data?.candidates ?? [],
    pending: discogsQuery.isPending && discogsQuery.fetchStatus !== "idle",
    problem: discogsQuery.isError ? problemOf(discogsQuery.error) : undefined,
    retry: () => void discogsQuery.refetch(),
    retrying: discogsQuery.isFetching && discogsQuery.isError,
  };
  const mbAnswer: SourceAnswer<MusicBrainzReleaseSummary> = {
    source: "musicbrainz",
    candidates: matches.map((m) => m.release),
    pending: false,
    retry: () => {},
    retrying: false,
  };

  const collectionId = chosenCopy?.collection_id ?? target.collectionId;
  const collection = collectionId == null ? undefined : collections.byId.get(collectionId);
  const usable = (id: number | null | undefined) => id != null && libraries.some((l) => l.id === id);
  const suggestion = usable(collection?.default_media_library_id)
    ? { id: collection!.default_media_library_id!, why: `${collection!.name}'s default` }
    : usable(session.last_media_library_id)
      ? { id: session.last_media_library_id!, why: "last used here" }
      : libraries[0] && { id: libraries[0].id, why: undefined };
  const libraryId = usable(chosenLibrary) ? chosenLibrary : suggestion?.id;

  const submit = async () => {
    if (libraryId == null) return;
    setBusy(true);
    try {
      let copy: Copy;
      if (chosenCopy) {
        copy = chosenCopy;
      } else {
        if (target.collectionId == null) return;
        const { data } = await addCopy({
          body: {
            ...(newOf != null ? { release_id: newOf } : { musicbrainz_id: picked.id, discogs_id: discogs?.id }),
            collection_id: target.collectionId,
            location_id: target.locationId,
            discs: media ? [{ position, media_condition: media }] : [],
            sleeve_condition: sleeve,
          },
          throwOnError: true,
        });
        copy = data.copy;
        for (const warning of data.warnings) toast.warning(warning);
      }
      const disc = copy.discs.find((d) => d.position === position);
      if (!disc) throw new Error(`The Copy has no Disc ${position}.`);
      await startRip({
        path: { id: session.id },
        body: {
          disc_id: disc.id,
          media_library_id: libraryId,
          finish: { outcome: "new" },
          ...((chosenCopy || newOf != null) && (!linkOther || relink)
            ? { musicbrainz_id: picked.id, relink: linkOther }
            : {}),
        },
        throwOnError: true,
      });
      void queryClient.invalidateQueries({ queryKey: [{ _id: "listRipSessions" }] });
      onClose();
    } catch (error) {
      toast.danger("The Rip didn't start", { description: errorMessage(error) });
    } finally {
      setBusy(false);
    }
  };

  const ready = libraryId != null && (chosenCopy != null || target.collectionId != null);

  return (
    <Dialog
      open
      onOpenChange={(open) => !open && onClose()}
      size="lg"
      title={`New disc in ${agent.name} · ${driveName(drive)}`}
      description={
        <>
          {session.tracks.length} Tracks · disc ID <Code>{session.musicbrainz_id}</Code> ·
          {knownReleases.length > 0 ? " no Disc has it yet" : " not in Discurator"}
        </>
      }
      start={
        <Button
          icon={Eject}
          onClick={() => {
            onEject();
            onClose();
          }}
        >
          Eject instead
        </Button>
      }
      action={
        <Button icon="start" variant="primary" type="submit" form={form} disabled={!ready} busy={busy}>
          {chosenCopy ? "Start Rip" : "Create and start Rip"}
        </Button>
      }
    >
      <Form id={form} onSubmit={() => ready && !busy && void submit()}>
        <Stack gap="groups">
          <SourceColumn
            answer={mbAnswer}
            picked={picked}
            onPick={(c) => {
              if (!c) return;
              setPicked(c);
              setDiscogs(undefined);
              setWhich(undefined);
              setRelink(false);
            }}
            required
            nothingLine="MusicBrainz doesn't know this disc."
          />
          {barcode && known == null && (
            <SourceColumn
              answer={discogsAnswer}
              picked={discogs}
              onPick={(d) => {
                setDiscogs(d);
                setWhich(undefined);
              }}
              collectionName={collection?.name}
              nothingLine="Discogs has nothing with this barcode. Link a Discogs release later from the Release's Sources."
            />
          )}
          <Stack>
            <SectionHeading title="The Copy in your hand" level={3} />
            {knownReleases.length > 0 && (
              <KnownReleases
                known={knownReleases}
                musicbrainz={picked}
                value={which}
                onChange={setWhich}
                position={position}
                newLabel={known != null ? undefined : "None of these: a new Release and Copy"}
              />
            )}
            <FindRelease
              onPick={(release) => {
                setSearched(release);
                setWhich(undefined);
              }}
            />
            {linkOther && (
              <CheckboxField
                checked={relink}
                onCheckedChange={setRelink}
                label={
                  <>
                    Its MusicBrainz link is another release (<Code>{theirLink}</Code>). Link it to this one instead.
                  </>
                }
              />
            )}
            {!chosenCopy && (
              <>
                <TargetFields target={target} onTargetChange={setTarget} />
                <FieldPair>
                  <Field label={`Disc ${position} (this one)`}>
                    <GradeSelect value={media} onChange={setMedia} />
                  </Field>
                  <Field label="Sleeve">
                    <GradeSelect sleeve value={sleeve} onChange={setSleeve} />
                  </Field>
                </FieldPair>
              </>
            )}
            <LibraryField
              label="Rip into Media library"
              libraries={libraries}
              value={libraryId}
              why={libraryId === suggestion?.id ? suggestion?.why : undefined}
              onChange={setLibrary}
              agent={agent}
            />
            <Text size="small" muted>
              {chosenCopy || newOf != null
                ? `${newOf != null ? "A new Copy of the Release is made, which is in Discurator already. " : ""}The disc ID is added to its Medium, so this disc matches next time.${
                    theirLink == null
                      ? " The Release is linked to this MusicBrainz release, and nothing else about it changes."
                      : linkOther && relink
                        ? " Its MusicBrainz link changes to this release, and nothing else about it changes."
                        : ""
                  }`
                : "The Release is created from MusicBrainz, Media and Tracks included, and Artists are matched by their MusicBrainz IDs. Other fields can be pulled later."}
            </Text>
          </Stack>
        </Stack>
      </Form>
    </Dialog>
  );
}

/** A Release's summary, as a list has it, from the Release itself. */
function summaryOf(release: Release): ReleaseSummary {
  return {
    id: release.id,
    title: release.title,
    artist_credit: release.artist_credit,
    barcode: release.barcode,
    catalogue_number: release.catalogue_number,
    labels: release.labels,
    country: release.country,
    created_at: release.created_at,
    updated_at: release.updated_at,
    date: release.date,
    discogs_id: release.discogs_id,
    front_image: release.front_image,
    genre: release.genre,
    genres: release.genres,
    packaging: release.packaging,
    comes_with: release.comes_with,
    status: release.status,
    original_date: release.original_date,
    label: release.label,
    musicbrainz_id: release.musicbrainz_id,
    medium_count: release.media.length,
    track_count: release.media.reduce((n, m) => n + m.tracks.length, 0),
  };
}
