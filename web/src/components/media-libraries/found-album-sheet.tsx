// A Found album's Sheet over the review (#79; design: "Scan · a Found
// album", "Scan · choosing another Release"), at `?album=<id>`, with
// Previous and Next through the page. It shows its tags beside the proposed
// Release (title, artist, year, then each track and its length), the Copy it
// becomes, what its logs claim, and its files. "Choose another…" is a step
// in the Sheet that picks another suggestion, a Release here, a MusicBrainz
// or Discogs link, or one made from its tags. After Confirm or Ignore it
// moves on to the next album.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import {
  Button,
  ComparedField,
  Comparison,
  Disclosure,
  Field,
  ItemRow,
  ItemRows,
  Notice,
  RadioCards,
  type RadioCardGroup,
  Row,
  SearchField,
  SectionHeading,
  Select,
  Sheet,
  ShowAllButton,
  Skeleton,
  Stack,
  Text,
  TextField,
  TextLink,
  toast,
} from "kumimono";
import { Columns2, DiscAlbum } from "lucide-react";
import { type ReactNode, useState } from "react";

import type { CopyChoice, FoundAlbum, FoundAlbumDetail, FoundAlbumFile, FoundLog, ReleaseChoice } from "@/client";
import {
  chooseForFoundAlbumMutation,
  getDiscogsReleaseOptions,
  getFoundAlbumOptions,
  getMusicbrainzReleaseOptions,
  getReleaseOptions,
  listReleaseCopiesOptions,
  listReleasesOptions,
} from "@/client/@tanstack/react-query.gen";
import { code, FactsLine, labelsLine } from "@/components/catalogue/facts";
import { yearOf } from "@/components/catalogue/names";
import { holdingFormatName } from "@/components/media-libraries/holding-search";
import { ErrorAlert } from "@/components/states";
import { StrengthMark } from "@/components/suggested-links/marks";
import { sentence } from "@/components/suggested-links/text";
import { isAdminOnly } from "@/lib/admin";
import { useCollections } from "@/lib/catalogue";
import { bytes, day, errorMessage } from "@/lib/format";
import { useUserNames } from "@/lib/user-names";

import { type AlbumActions, folderName } from "./found-albums";
import { claimLine, filesLine, logsLine, proposedSuggestion, sameRelease, suggestionSources } from "./found-album-text";

/** What choosing another Release has so far. */
type Choosing = { picked: ReleaseChoice | undefined; q: string; link: string };

export function FoundAlbumSheet({
  id,
  libraryId,
  actions,
  onClose,
  onPrev,
  onNext,
  position,
}: {
  id: number | undefined;
  libraryId: number;
  actions: AlbumActions;
  onClose: () => void;
  onPrev?: () => void;
  onNext?: () => void;
  /** "3 of 2,436 to review". */
  position?: string;
}) {
  // Kept while the Sheet closes, so it slides out with its album in it.
  const [shown, setShown] = useState(id);
  const [choosing, setChoosing] = useState<Choosing>();
  if (id !== shown) {
    if (id != null) setShown(id);
    if (choosing) setChoosing(undefined);
  }
  const query = useQuery({ ...getFoundAlbumOptions({ path: { id: shown ?? 0 } }), enabled: shown != null });
  const choose = useMutation({
    ...chooseForFoundAlbumMutation(),
    onSuccess: () => setChoosing(undefined),
    onError: (error) => !isAdminOnly(error) && toast.danger("Couldn't choose that Release", { description: errorMessage(error) }),
  });
  if (shown == null) return null;
  const a = query.data;
  const next = onNext ?? onClose;
  const title = a ? (a.folder ? `${a.folder}/` : folderName(a)) : "Found album";
  return (
    <Sheet
      open={id != null}
      onOpenChange={(open) => !open && onClose()}
      back="Found albums"
      label={position ? `Found album · ${position}` : "Found album"}
      title={title}
      mono={!!a}
      detail={a && filesLine(a)}
      onPrevious={onPrev}
      onNext={onNext}
      // A source that didn't answer says it beside why.
      actions={a && a.state !== "confirmed" && !a.lookup_failed && <Button icon="retry" onClick={() => actions.rematch(a)}>Match again</Button>}
      startAction={
        a?.state === "ignored" ? (
          <Button icon="undo" onClick={() => actions.unignore(a)}>Bring back</Button>
        ) : (
          a?.state === "pending" && (
            <Button icon="close" disabled={actions.busy} onClick={() => actions.ignore(a, next)}>
              Ignore
            </Button>
          )
        )
      }
      start={a?.state === "pending" ? "Nothing on the disk changes" : undefined}
      cancel={false}
      action={
        a?.state === "pending" && (
          <Button
            icon="check"
            variant="primary"
            disabled={actions.busy}
            disabledReason={a.proposal.release ? undefined : "Choose a Release first"}
            onClick={() =>
              actions.confirm(a, () => {
                toast.success(`Confirmed ${folderName(a)}`);
                next();
              })
            }
          >
            Confirm
          </Button>
        )
      }
      step={
        a &&
        choosing && {
          label: "Choose a Release",
          title,
          mono: true,
          detail: filesLine(a),
          onBack: () => setChoosing(undefined),
          action: (
            <Button
              icon="check"
              variant="primary"
              disabled={!choosing.picked}
              busy={choose.isPending}
              onClick={() =>
                choosing.picked &&
                choose.mutate({
                  path: { id: a.id },
                  body: { release: choosing.picked, copy: a.copy_choice ?? null },
                })
              }
            >
              Use this Release
            </Button>
          ),
          children: <ChooseRelease album={a} choosing={choosing} onChange={setChoosing} />,
        }
      }
    >
      {query.isError ? (
        <ErrorAlert title="Couldn't load the Found album" onRetry={() => void query.refetch()}>
          {errorMessage(query.error)}
        </ErrorAlert>
      ) : !a ? (
        <Stack>
          <Skeleton shape="heading" width="1/3" />
          <Skeleton />
          <Skeleton />
          <Skeleton width="2/3" />
        </Stack>
      ) : (
        <Stack gap="groups">
          <About album={a} libraryId={libraryId} onRematch={() => actions.rematch(a)} />
          <ReleaseSection
            key={a.id}
            album={a}
            onChoose={
              a.state === "pending"
                ? () =>
                    setChoosing({
                      picked: a.proposal.release ?? undefined,
                      q: [a.title, a.album_artist].filter(Boolean).join(" "),
                      link: "",
                    })
                : undefined
            }
          />
          {a.state === "pending" && <CopySection album={a} actions={actions} />}
          {a.logs.length > 0 && <Logs logs={a.logs} />}
          <Files files={a.files} />
        </Stack>
      )}
    </Sheet>
  );
}

/** Where it stands: confirmed, ignored, still being matched, or a source that didn't answer. */
function About({
  album,
  libraryId,
  onRematch,
}: {
  album: FoundAlbum;
  libraryId: number;
  onRematch: () => void;
}) {
  if (album.state === "pending" && album.matched && !album.lookup_failed) return null;
  return (
    <Stack gap="related">
      {album.state === "confirmed" && (
        <Text>
          Confirmed {album.confirmed_at ? day(album.confirmed_at) : ""}.{" "}
          {album.holding_id != null && (
            <TextLink
              link={<Link to="/media-libraries/$id" params={{ id: libraryId }} search={{ holding: album.holding_id }} />}
            >
              Open its Holding
            </TextLink>
          )}
        </Text>
      )}
      {album.state === "ignored" && <Text muted>Ignored: later Scans leave it be.</Text>}
      {album.lookup_failed && (
        <Notice
          tone="warning"
          actions={album.state !== "confirmed" && <Button icon="retry" onClick={onRematch}>Match again</Button>}
        >
          {album.lookup_failed}
        </Notice>
      )}
      {!album.matched && <Text muted>Still being matched: its suggestions come in a moment.</Text>}
    </Stack>
  );
}

/** A Release's tracks, whichever source it is from, for comparing. */
type Side = { title: string; artist?: string | null; year?: string; facts?: ReactNode; tracks: { title: string; length?: number | null }[] };

/**
 * The proposed Release's side of the comparison. A Release here is read at
 * once; one on MusicBrainz or Discogs is fetched only when `ask`, after the
 * User clicks for it (#1016), or when this browser has it already.
 */
function useProposedRelease(
  choice: ReleaseChoice | null | undefined,
  ask: boolean,
): { side?: Side; pending: boolean; failed: boolean; asked: boolean } {
  const queryClient = useQueryClient();
  const ours = useQuery({
    ...getReleaseOptions({ path: { id: choice?.from === "release" ? choice.release_id : 0 } }),
    enabled: choice?.from === "release",
  });
  const mbOptions = getMusicbrainzReleaseOptions({
    path: { id: choice?.from === "musicbrainz" ? choice.musicbrainz_id : "" },
  });
  const dgOptions = getDiscogsReleaseOptions({ path: { id: choice?.from === "discogs" ? choice.discogs_id : 0 } });
  const asked =
    ask ||
    (choice?.from === "musicbrainz" && queryClient.getQueryData(mbOptions.queryKey) !== undefined) ||
    (choice?.from === "discogs" && queryClient.getQueryData(dgOptions.queryKey) !== undefined);
  const mb = useQuery({ ...mbOptions, enabled: choice?.from === "musicbrainz" && asked, retry: false });
  const dg = useQuery({ ...dgOptions, enabled: choice?.from === "discogs" && asked, retry: false });
  if (!choice || choice.from === "tags") return { pending: false, failed: false, asked: true };
  if (choice.from === "release") {
    const r = ours.data;
    return {
      asked: true,
      pending: ours.isPending,
      failed: ours.isError,
      side: r && {
        title: r.title.display.value,
        artist: r.artist_credit.display,
        year: yearOf(r.date),
        facts: labelsLine([{ label: r.label, number: r.catalogue_number }]),
        tracks: r.media.flatMap((m) => m.tracks.map((t) => ({ title: t.title.display.value, length: t.length_ms }))),
      },
    };
  }
  if (choice.from === "musicbrainz") {
    const r = mb.data;
    return {
      asked,
      pending: asked && mb.isPending,
      failed: mb.isError,
      side: r && {
        title: r.title,
        artist: r.artist,
        year: yearOf(r.date),
        facts: labelsLine(r.labels.map((l) => ({ label: l.name, number: l.catalogue_number }))),
        tracks: r.media.flatMap((m) => m.tracks.map((t) => ({ title: t.title, length: t.length_ms }))),
      },
    };
  }
  const r = dg.data;
  return {
    asked,
    pending: asked && dg.isPending,
    failed: dg.isError,
    side: r && {
      title: r.title,
      artist: r.artist,
      year: yearOf(r.date),
      facts: labelsLine(r.labels.map((l) => ({ label: l.name, number: l.catalogue_number }))),
      tracks: r.tracklist.filter((t) => t.kind === "track").map((t) => ({ title: t.title, length: t.length_ms })),
    },
  };
}

function tag(file: FoundAlbumFile | undefined, name: string): string | undefined {
  const tags = (file?.tags ?? []) as unknown as { name: string; value: string }[];
  return tags.find((t) => t.name.toUpperCase() === name)?.value;
}

function duration(ms: number | null | undefined): string {
  if (ms == null) return "";
  const s = Math.round(ms / 1000);
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
}

const differs = (a: string | undefined | null, b: string | undefined | null) =>
  !!a && !!b && a.trim().toLowerCase() !== b.trim().toLowerCase();

/** How many Tracks show before the rest are asked for. */
const shownTracks = 8;

function ReleaseSection({ album, onChoose }: { album: FoundAlbumDetail; onChoose?: () => void }) {
  const choice = album.proposal.release;
  const suggestion = proposedSuggestion(album);
  const [compare, setCompare] = useState(false);
  const { side, pending, failed, asked } = useProposedRelease(choice, compare);
  const tracks = album.files.filter((f) => f.kind === "track");
  const first = tracks[0];
  const tags: Side = {
    title: tag(first, "ALBUM") ?? album.title ?? "",
    artist: tag(first, "ALBUMARTIST") ?? album.album_artist,
    year: yearOf(tag(first, "DATE")),
    tracks: tracks.map((f) => ({ title: tag(f, "TITLE") ?? f.path.slice(f.path.lastIndexOf("/") + 1), length: f.duration_ms })),
  };
  const source = choice?.from === "musicbrainz" ? "MusicBrainz" : "Discogs";
  return (
    <Stack>
      <SectionHeading
        title="Release"
        level={3}
        actions={
          onChoose && (
            <Button icon={DiscAlbum} size="sm" onClick={onChoose}>
              {choice ? "Choose another…" : "Choose a Release…"}
            </Button>
          )
        }
      />
      {!choice ? (
        <Text tone="warning">Nothing matched it. Choose a Release, or create one from its tags, to confirm it.</Text>
      ) : choice.from === "tags" ? (
        <Stack gap="title">
          <Text strong>Made from its tags on confirming</Text>
          <Text size="small" muted>
            {[tags.title, tags.artist, tags.year].filter(Boolean).join(" · ")}: one Medium per disc, with each Track's
            title, artist and length.
          </Text>
        </Stack>
      ) : (
        <Stack gap="related">
          <Stack gap="title">
            <Row>
              <Text strong>{side?.title ?? suggestion?.title ?? "…"}</Text>
              {suggestion && <StrengthMark strength={suggestion.strength} />}
            </Row>
            <Text size="small" muted>
              <FactsLine
                parts={[
                  suggestion && suggestionSources[suggestion.source],
                  side?.artist ?? suggestion?.artist,
                  side?.year,
                  side?.facts,
                  side && `${side.tracks.length} ${side.tracks.length === 1 ? "Track" : "Tracks"}`,
                ]}
              />
            </Text>
            {suggestion && <Text size="small">{sentence(suggestion.why)}.</Text>}
            {choice.from !== "release" && (
              <Text size="small" muted>
                Confirming makes it from {source}, as Add does.
              </Text>
            )}
            {failed && (
              <Text size="small" tone="warning">
                Couldn't fetch it to compare. Its suggestion stands.
              </Text>
            )}
          </Stack>
          {!asked && choice.from !== "release" && (
            <Row>
              <Button icon={Columns2} size="sm" onClick={() => setCompare(true)}>
                Compare with {source}
              </Button>
            </Row>
          )}
        </Stack>
      )}
      {side && <Compared tags={tags} side={side} />}
      {pending && choice && choice.from !== "tags" && (
        <Stack gap="related">
          <Skeleton />
          <Skeleton />
          <Skeleton width="2/3" />
        </Stack>
      )}
    </Stack>
  );
}

/** Its tags beside the Release: the album's own, then each Track's title and length. */
function Compared({ tags, side }: { tags: Side; side: Side }) {
  const [all, setAll] = useState(false);
  const rows = Math.max(tags.tracks.length, side.tracks.length);
  const trackDiffers = (i: number) => {
    const a = tags.tracks[i];
    const b = side.tracks[i];
    if (!a || !b) return true;
    return differs(a.title, b.title) || (a.length != null && b.length != null && Math.abs(a.length - b.length) > 5000);
  };
  const indexes = Array.from({ length: rows }, (_, i) => i);
  const differing = indexes.filter(trackDiffers).length;
  return (
    <>
      <Comparison label="Release" yours="Its tags" theirs="The Release">
        <ComparedField label="Title" yours={tags.title} theirs={side.title} differs={differs(tags.title, side.title)} />
        <ComparedField
          label="Album artist"
          yours={tags.artist}
          theirs={side.artist}
          differs={differs(tags.artist, side.artist)}
        />
        <ComparedField label="Year" yours={tags.year} theirs={side.year} differs={differs(tags.year, side.year)} />
      </Comparison>
      <SectionHeading title="Tracks" level={4} note={differing === 0 ? "Every Track agrees" : `${differing} differ`} />
      <Comparison label="Tracks" yours="Its tags" theirs="The Release">
        {(all ? indexes : indexes.slice(0, shownTracks)).map((i) => (
          <ComparedField
            key={i}
            label={`${i + 1}`}
            yours={trackLine(tags.tracks[i])}
            theirs={trackLine(side.tracks[i])}
            differs={trackDiffers(i)}
          />
        ))}
      </Comparison>
      <ShowAllButton total={rows} limit={shownTracks} open={all} onOpenChange={setAll} />
    </>
  );
}

/** "Ghost Notes · 4:12". */
function trackLine(track: Side["tracks"][number] | undefined): string | undefined {
  return track && [track.title, duration(track.length)].filter(Boolean).join(" · ");
}

function CopySection({ album, actions }: { album: FoundAlbum; actions: AlbumActions }) {
  const collections = useCollections();
  const { nameOf } = useUserNames();
  const copy = album.proposal.copy;
  const releaseId = album.proposal.release?.from === "release" ? album.proposal.release.release_id : undefined;
  const copies = useQuery({
    ...listReleaseCopiesOptions({ path: { id: releaseId ?? 0 } }),
    enabled: releaseId != null,
  });
  const physical = (copies.data ?? []).filter((c) => c.kind === "physical");
  const value =
    copy.kind === "files_of_copy" ? `copy-${copy.copy_id}` : copy.kind === "new_digital_copy" ? "digital" : "holding";
  const digitalCollection = copy.kind === "new_digital_copy" ? copy.collection_id : (collections.data?.[0]?.id ?? 0);
  const set = (next: CopyChoice) => actions.setCopy(album, next);
  return (
    <Stack>
      <SectionHeading
        title="Copy"
        level={3}
        note={releaseId != null && physical.length === 0 ? "The Release has no physical Copy" : undefined}
      />
      <RadioCards
        label="Confirm it as"
        value={value}
        onValueChange={(v) => {
          if (v === "holding") set({ kind: "holding_only" });
          else if (v === "digital") set({ kind: "new_digital_copy", collection_id: digitalCollection });
          else set({ kind: "files_of_copy", copy_id: Number(v.slice("copy-".length)) });
        }}
        options={[
          ...physical.map((c) => ({
            value: `copy-${c.id}`,
            label: `The files of a Copy in ${collections.byId.get(c.collection_id)?.name ?? "a Collection"}`,
            description: "Its Imported Rips go on that Copy's Discs.",
          })),
          {
            value: "digital",
            label: "A new Digital Copy",
            fields: (
              <Field label="Collection">
                <Select
                  value={String(digitalCollection)}
                  onValueChange={(v) => set({ kind: "new_digital_copy", collection_id: Number(v) })}
                  options={(collections.data ?? []).map((c) => ({
                    value: String(c.id),
                    label: c.name,
                    detail: nameOf(c.owner),
                  }))}
                />
              </Field>
            ),
          },
          {
            value: "holding",
            label: "Holding only",
            description: "The files, with no Copy: nobody's, in no Collection.",
          },
        ]}
      />
    </Stack>
  );
}

function Logs({ logs }: { logs: FoundLog[] }) {
  return (
    <Stack>
      <SectionHeading title="Logs" level={3} note="What they claim; checked after confirming" />
      <ItemRows label="Logs">
        {logs.map((l) => {
          const errors = l.log.tracks.filter((t) => t.errors).length;
          return (
            <ItemRow
              key={l.path}
              mono
              title={l.path}
              description={[
                logsLine([l]),
                l.log.drive,
                l.log.read_offset != null && `read offset ${l.log.read_offset > 0 ? "+" : ""}${l.log.read_offset}`,
                l.disc_id && `disc ID ${l.disc_id.slice(0, 10)}…`,
                l.log.range && "a range rip",
              ]
                .filter(Boolean)
                .join(" · ")}
            >
              <Text size="small">
                {claimLine([l]) ?? "No AccurateRip results"}
                {errors > 0 ? `, errors in ${errors} ${errors === 1 ? "Track" : "Tracks"}` : ", no errors"}
              </Text>
            </ItemRow>
          );
        })}
      </ItemRows>
      <Text size="small" muted>
        Confirming checks the files against them: each lossless Track decoded and its CRC compared, and the audio looked
        up in AccurateRip and CTDB for a Verdict of our own.
      </Text>
    </Stack>
  );
}

function Files({ files }: { files: FoundAlbumFile[] }) {
  return (
    <Disclosure label={`${files.length} ${files.length === 1 ? "file" : "files"}`}>
      <Stack gap="title">
        {files.map((f) => (
          <Row
            key={f.path}
            align="baseline"
            end={
              <Text size="small" muted numbers>
                {f.kind === "track" ? (f.audio_format ? holdingFormatName(f.audio_format) : "kept as is") : f.kind} ·{" "}
                {bytes(f.size)}
              </Text>
            }
          >
            <Text mono>{f.path}</Text>
          </Row>
        ))}
      </Stack>
    </Disclosure>
  );
}

/** A MusicBrainz release's id from a link or the id itself, else a Discogs release's. */
function parseLink(text: string): ReleaseChoice | undefined {
  const t = text.trim();
  const mb = t.match(/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/i);
  if (mb && (/musicbrainz/i.test(t) || mb[0] === t)) return { from: "musicbrainz", musicbrainz_id: mb[0].toLowerCase() };
  const dg = t.match(/discogs\.com\/(?:[^/]+\/)?release\/(\d+)/i) ?? t.match(/^\[?r?(\d+)\]?$/i);
  if (dg) return { from: "discogs", discogs_id: Number(dg[1]) };
  return undefined;
}

function choiceKey(c: ReleaseChoice): string {
  switch (c.from) {
    case "release":
      return `release-${c.release_id}`;
    case "musicbrainz":
      return `mb-${c.musicbrainz_id}`;
    case "discogs":
      return `dg-${c.discogs_id}`;
    case "tags":
      return "tags";
  }
}

function suggestionChoice(s: FoundAlbum["suggestions"][number]): ReleaseChoice {
  if (s.source === "discurator") return { from: "release", release_id: s.release_id! };
  return s.source === "musicbrainz"
    ? { from: "musicbrainz", musicbrainz_id: s.musicbrainz_id! }
    : { from: "discogs", discogs_id: s.discogs_id! };
}

/** The Sheet's step that picks another Release. */
function ChooseRelease({
  album,
  choosing,
  onChange,
}: {
  album: FoundAlbumDetail;
  choosing: Choosing;
  onChange: (choosing: Choosing) => void;
}) {
  const current = album.proposal.release;
  const { picked, q, link } = choosing;
  const linked = parseLink(link);
  const search = useQuery({
    ...listReleasesOptions({ query: { q: q.trim(), limit: 8 } }),
    enabled: q.trim().length >= 2,
  });
  const found = search.data?.releases ?? [];
  const here = found.filter((r) => !album.suggestions.some((s) => s.release_id === r.id));
  const choices = new Map<string, ReleaseChoice>();
  const remember = (choice: ReleaseChoice) => {
    const key = choiceKey(choice);
    choices.set(key, choice);
    return key;
  };
  const groups: RadioCardGroup[] = [];
  if (album.suggestions.length > 0) {
    groups.push({
      label: "What matching suggested",
      options: album.suggestions.map((s) => ({
        value: remember(suggestionChoice(s)),
        label: s.title,
        badge: <StrengthMark strength={s.strength} />,
        description: [
          [
            current && sameRelease(s, current) && "Proposed",
            suggestionSources[s.source],
            s.artist,
            s.track_count && `${s.track_count} ${s.track_count === 1 ? "Track" : "Tracks"}`,
          ]
            .filter(Boolean)
            .join(" · "),
          sentence(s.why),
        ].join(". "),
      })),
    });
  }
  if (here.length > 0) {
    groups.push({
      label: "A Release already here",
      options: here.map((r) => ({
        value: remember({ from: "release", release_id: r.id }),
        label: r.title.display.value,
        description: (
          <FactsLine
            parts={[
              r.artist_credit.display,
              yearOf(r.date),
              r.label,
              code(r.catalogue_number),
              `${r.medium_count} ${r.medium_count === 1 ? "Medium" : "Media"}`,
            ]}
          />
        ),
      })),
    });
  }
  // One that matching suggested too is among those.
  if (linked && !choices.has(choiceKey(linked))) {
    groups.push({
      label: "From MusicBrainz or Discogs",
      options: [
        {
          value: remember(linked),
          label: linked.from === "musicbrainz" ? "This MusicBrainz release" : "This Discogs release",
          description: "Confirming makes the Release from it, as Add does.",
        },
      ],
    });
  }
  groups.push({
    label: "None of these",
    options: [
      {
        value: remember({ from: "tags" }),
        label: "Create a Release from its tags",
        description: `${[album.title, album.album_artist].filter(Boolean).join(" by ") || "Its tags"}: one Medium per disc, with each Track's title, artist and length.`,
      },
    ],
  });
  return (
    <Stack gap="groups">
      <Stack>
        <Field
          label="Search Releases"
          hint={
            search.data && found.length === 0
              ? "No Release here matches."
              : "Those already here; what it finds shows below."
          }
        >
          <SearchField value={q} onValueChange={(q) => onChange({ ...choosing, q })} placeholder="Search Releases" />
        </Field>
        <Field
          label="MusicBrainz or Discogs release"
          error={link.trim() && !linked && "That isn't a MusicBrainz or Discogs release link."}
        >
          <TextField
            value={link}
            onValueChange={(link) => onChange({ ...choosing, link, picked: parseLink(link) ?? picked })}
            placeholder="Paste a MusicBrainz or Discogs release link, or an ID"
          />
        </Field>
      </Stack>
      <RadioCards
        label="Release"
        value={picked && choiceKey(picked)}
        onValueChange={(key) => onChange({ ...choosing, picked: choices.get(key) })}
        options={groups}
      />
    </Stack>
  );
}
