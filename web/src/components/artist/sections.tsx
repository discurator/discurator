// The Artist page's own cards, each edited on its own as the Release page's
// are: Name (the Original, its Variants and the sort name), Details (#876:
// its type, country, area, dates and disambiguation), and the Sources tab
// (the MusicBrainz and Discogs artists it is, and what each said of it, #867).

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import {
  Badge,
  Button,
  Card,
  ClashField,
  Code,
  Confirm,
  DetailColumns,
  EditCard,
  EmptyValue,
  Fact,
  Facts,
  Field,
  FieldPair,
  ItemRow,
  ItemRows,
  Notice,
  RetryButton,
  Select,
  Skeleton,
  Stack,
  Text,
  TextField,
  TextLink,
  toast,
} from "kumimono";
import { CloudDownload, Database, Info, Link2, MicVocal } from "lucide-react";
import { type ReactNode, useState } from "react";

import {
  type Artist,
  type ArtistInputWritable,
  type ArtistRef,
  type ArtistType,
  type MetadataSource,
  replaceArtist,
  type SnapshotInfo,
  type TextWritable,
} from "@/client";
import {
  deleteArtistSnapshotMutation,
  getArtistOptions,
  getArtistQueryKey,
  listArtistSnapshotsOptions,
  listArtistSnapshotsQueryKey,
  refreshArtistSnapshotsMutation,
} from "@/client/@tanstack/react-query.gen";
import { artistInput, artistUrls, parseDiscogsArtist, parseMusicBrainzArtist } from "@/components/artist/input";
import { countryName } from "@/components/release/countries";
import { CountryPicker, VariantList } from "@/components/release/details";
import { CardForm, type ConflictField, showText, useEdit } from "@/components/release/editing";
import { blankToNull, isPartialDate, sameText, textInput } from "@/components/release/input";
import { sourceNames } from "@/components/release/pull";
import { cleanText, VariantField } from "@/components/release/variant-field";
import { artistTypeNames, artistTypes, dateNames } from "@/lib/artist-types";
import { day, errorMessage } from "@/lib/format";
import { tooLong } from "@/lib/limits";
import { keepAnswer } from "@/live/stale";

/** `useEdit` for one of an Artist's cards. */
function useArtistEdit<D>(
  artist: Artist,
  toDraft: (artist: Artist) => D,
  fieldsOf: (start: D, theirs: D, mine: D) => ConflictField<D>[],
) {
  const queryClient = useQueryClient();
  const path = { id: artist.id };
  return useEdit<Artist, ArtistInputWritable, D>(
    {
      what: "Artist",
      object: artist,
      fetch: () => queryClient.fetchQuery({ ...getArtistOptions({ path }), staleTime: 0 }),
      input: artistInput,
      put: async (headers, body) => {
        const { data } = await replaceArtist({ path, headers, body, throwOnError: true });
        keepAnswer(queryClient, getArtistQueryKey({ path }), data);
      },
      refusal,
    },
    toDraft,
    fieldsOf,
  );
}

/**
 * The Artist a 409 says already has the MusicBrainz or Discogs artist ID
 * that a save gave this one (#397), if that's what refused it.
 */
function heldBy(error: unknown): ArtistRef | undefined {
  if (!error || typeof error !== "object" || !("held_by" in error)) return undefined;
  return (error as { held_by?: ArtistRef | null }).held_by ?? undefined;
}

/** A refused save in words: who has the link, with a link to them, or the server's message. */
function refusal(error: unknown): ReactNode {
  const held = heldBy(error);
  if (!held) return errorMessage(error);
  return (
    <>
      Already used by{" "}
      <TextLink link={<Link to="/artists/$id" params={{ id: held.id }} />}>{held.name.display.value}</TextLink>. Open it
      to see whether it's the same Artist.
    </>
  );
}

export function NameSection({ artist }: { artist: Artist }) {
  return (
    <EditCard icon={MicVocal} title="Name" editor={(close) => <NameEditor artist={artist} done={close} />}>
      <Facts layout="above">
        <Fact label="Name" wide>
          <Stack gap="title">
            <Text>{artist.name.display.value}</Text>
            {artist.name.display.tag && (
              <Text size="small" muted>
                {artist.name.original} · Original
              </Text>
            )}
            {artist.name.variants.length > 0 ? (
              <VariantList text={artist.name} />
            ) : (
              <Text size="small" muted>
                No Variants yet.
              </Text>
            )}
          </Stack>
        </Fact>
        <Fact label="Sort name" wide>
          {artist.sort_name}
        </Fact>
      </Facts>
    </EditCard>
  );
}

type NameDraft = { name: TextWritable; sort_name: string };

const nameDraft = (artist: Artist): NameDraft => ({ name: textInput(artist.name), sort_name: artist.sort_name });

const nameFields: ConflictField<NameDraft>[] = [
  {
    key: "name",
    label: "Name",
    get: (d) => d.name,
    put: (d, from) => ({ ...d, name: from.name }),
    show: (d) => showText(d.name),
  },
  {
    key: "sort_name",
    label: "Sort name",
    get: (d) => d.sort_name,
    put: (d, from) => ({ ...d, sort_name: from.sort_name }),
    show: (d) => d.sort_name,
  },
];

function NameEditor({ artist, done }: { artist: Artist; done: () => void }) {
  const edit = useArtistEdit(artist, nameDraft, () => nameFields);
  const { draft, setDraft, start, clash } = edit;
  const save = () =>
    edit.save(
      (input) => ({ ...input, name: cleanText(draft.name), sort_name: blankToNull(draft.sort_name) }),
      "Name saved",
      done,
    );
  return (
    <CardForm
      title="Name"
      edit={edit}
      dirty={!sameText(draft.name, start.name) || draft.sort_name !== start.sort_name}
      onSave={save}
    >
      <ClashField label="Name" clash={clash("name")}>
        <VariantField
          checked
          label="Name"
          value={draft.name}
          onChange={(name) => setDraft((d) => ({ ...d, name }))}
          saved={artist.name}
        />
      </ClashField>
      <ClashField label="Sort name" clash={clash("sort_name")}>
        <SortNameField
          value={draft.sort_name}
          original={draft.name.original}
          onChange={(sort_name) => setDraft((d) => ({ ...d, sort_name }))}
        />
      </ClashField>
    </CardForm>
  );
}

/** The sort name, which left blank is `original`, the name's Original. */
export function SortNameField({
  value,
  original,
  onChange,
}: {
  value: string;
  original: string;
  onChange: (sortName: string) => void;
}) {
  return (
    <Field
      label="Sort name"
      hint="What lists are ordered by, such as “Beatles, The”. Left blank, it's the Original."
      error={tooLong(value.trim() || original, "sort_name")}
    >
      <TextField value={value} placeholder={original} onValueChange={onChange} />
    </Field>
  );
}

export function DetailsSection({ artist }: { artist: Artist }) {
  const names = dateNames(artist.artist_type);
  const empty =
    !artist.artist_type &&
    !artist.country &&
    !artist.area &&
    !artist.begin_date &&
    !artist.end_date &&
    !artist.disambiguation;
  return (
    <EditCard icon={Info} title="Details" editor={(close) => <DetailsEditor artist={artist} done={close} />}>
      {empty ? (
        <Text muted>
          No type, area or dates yet.{" "}
          {artist.musicbrainz_id
            ? "MusicBrainz may have them: pull them in, or type them in."
            : `Only MusicBrainz has them: link ${artist.name.display.value} to it to pull them, or type them in.`}
        </Text>
      ) : (
        <Facts layout="above">
          <Fact label="Type">{artist.artist_type ? artistTypeNames[artist.artist_type] : <EmptyValue />}</Fact>
          <Fact label="Country">{artist.country ? countryName(artist.country) : <EmptyValue />}</Fact>
          <Fact label="Area">{artist.area || <EmptyValue />}</Fact>
          <Fact label={`${names.begin} · ${names.end}`}>
            {artist.begin_date ? <Code>{artist.begin_date}</Code> : <EmptyValue />}
            {" · "}
            {artist.end_date ? (
              <Code>{artist.end_date}</Code>
            ) : (
              <EmptyValue>{artist.begin_date && names.end === "Broke up" ? "still active" : undefined}</EmptyValue>
            )}
          </Fact>
          {artist.disambiguation && (
            <Fact label="Disambiguation" wide>
              {artist.disambiguation}
            </Fact>
          )}
        </Facts>
      )}
    </EditCard>
  );
}

type DetailsDraft = {
  /** Blank is not set. */
  artist_type: ArtistType | "";
  country: string;
  area: string;
  begin_date: string;
  end_date: string;
  disambiguation: string;
};

const detailsDraft = (artist: Artist): DetailsDraft => ({
  artist_type: artist.artist_type ?? "",
  country: artist.country ?? "",
  area: artist.area ?? "",
  begin_date: artist.begin_date ?? "",
  end_date: artist.end_date ?? "",
  disambiguation: artist.disambiguation ?? "",
});

/** The Details fields, each asked about on its own after a refused save. */
const detailsFields: ConflictField<DetailsDraft>[] = (
  [
    ["artist_type", "Type", false],
    ["country", "Country", false],
    ["area", "Area", false],
    ["begin_date", "Begin date", true],
    ["end_date", "End date", true],
    ["disambiguation", "Disambiguation", false],
  ] as const
).map(([key, label, mono]) => ({
  key,
  label,
  mono,
  get: (d) => d[key],
  put: (d, from) => ({ ...d, [key]: from[key] }),
  show: (d) => {
    switch (key) {
      case "artist_type":
        return d.artist_type ? artistTypeNames[d.artist_type] : "Not set";
      case "country":
        return countryName(d.country) ?? d.country;
      default:
        return d[key];
    }
  },
}));

function DetailsEditor({ artist, done }: { artist: Artist; done: () => void }) {
  const edit = useArtistEdit(artist, detailsDraft, () => detailsFields);
  const { draft, setDraft, start, clash } = edit;
  const set = <K extends keyof DetailsDraft>(key: K, value: DetailsDraft[K]) =>
    setDraft((d) => ({ ...d, [key]: value }));
  const names = dateNames(draft.artist_type || null);
  const dateProblem = (value: string) =>
    value.trim() && !isPartialDate(value.trim()) ? "Write the dates as YYYY, YYYY-MM or YYYY-MM-DD." : undefined;
  const save = () =>
    edit.save(
      (input) => ({
        ...input,
        artist_type: draft.artist_type || null,
        country: blankToNull(draft.country),
        area: blankToNull(draft.area),
        begin_date: blankToNull(draft.begin_date),
        end_date: blankToNull(draft.end_date),
        disambiguation: blankToNull(draft.disambiguation),
      }),
      "Details saved",
      done,
    );
  return (
    <CardForm
      title="Details"
      edit={edit}
      dirty={JSON.stringify(draft) !== JSON.stringify(start)}
      onSave={save}
    >
      <FieldPair>
        <ClashField label="Type" clash={clash("artist_type")}>
          <Field label="Type" hint="Person, Group, Orchestra, Choir, Character or Other">
            <Select
              placeholder="Not set"
              value={draft.artist_type || undefined}
              onValueChange={(v) => set("artist_type", (v as ArtistType | undefined) ?? "")}
              options={artistTypes.map((type) => ({ value: type, label: artistTypeNames[type] }))}
            />
          </Field>
        </ClashField>
        <ClashField label="Country" clash={clash("country")}>
          <Field label="Country">
            <CountryPicker value={draft.country} onChange={(country) => set("country", country)} />
          </Field>
        </ClashField>
      </FieldPair>
      <ClashField label="Area" clash={clash("area")}>
        <Field label="Area" hint="A city or a region, as MusicBrainz names it">
          <TextField maxLength={200} value={draft.area} onValueChange={(area) => set("area", area)} />
        </Field>
      </ClashField>
      <FieldPair>
        <ClashField label={names.begin} clash={clash("begin_date")}>
          <Field label={names.begin} hint="YYYY-MM-DD, YYYY-MM or YYYY" error={dateProblem(draft.begin_date)}>
            <TextField
              mono
              inputMode="numeric"
              value={draft.begin_date}
              onValueChange={(date) => set("begin_date", date)}
            />
          </Field>
        </ClashField>
        <ClashField label={names.end} clash={clash("end_date")}>
          <Field label={names.end} error={dateProblem(draft.end_date)}>
            <TextField
              mono
              inputMode="numeric"
              placeholder={names.end === "Broke up" ? "Still active" : undefined}
              value={draft.end_date}
              onValueChange={(date) => set("end_date", date)}
            />
          </Field>
        </ClashField>
      </FieldPair>
      <ClashField label="Disambiguation" clash={clash("disambiguation")}>
        <Field label="Disambiguation" hint="Tells it apart from Artists of the same name">
          <TextField
            maxLength={500}
            value={draft.disambiguation}
            onValueChange={(disambiguation) => set("disambiguation", disambiguation)}
          />
        </Field>
      </ClashField>
    </CardForm>
  );
}

const sources: MetadataSource[] = ["discogs", "musicbrainz"];

/** The Artist's ID on `source`, and its page there. */
function linkOf(artist: Artist, source: MetadataSource): { id: string; href: string } | undefined {
  if (source === "musicbrainz") {
    const id = artist.musicbrainz_id;
    return id ? { id, href: artistUrls.musicbrainz(id) } : undefined;
  }
  const id = artist.discogs_id;
  return id != null ? { id: String(id), href: artistUrls.discogs(id) } : undefined;
}

/** The Sources tab, as the Release page's is: the Artist's links, and what each source said of it. */
export function SourcesTab({ artist }: { artist: Artist }) {
  return <DetailColumns start={<LinksSection artist={artist} />} end={<Snapshots artist={artist} />} />;
}

function LinksSection({ artist }: { artist: Artist }) {
  return (
    <EditCard icon={Link2} title="Links" editor={(close) => <LinksEditor artist={artist} done={close} />}>
      <Facts>
        {sources.map((source) => {
          const link = linkOf(artist, source);
          return (
            <Fact key={source} label={sourceNames[source]} mono={!!link}>
              {link ? <TextLink href={link.href}>{link.id}</TextLink> : <EmptyValue>Not linked</EmptyValue>}
            </Fact>
          );
        })}
      </Facts>
      <Text size="small" muted>
        An Artist linked to MusicBrainz is offered its aliases there as Variants, and its type, area and dates to pull.
      </Text>
    </EditCard>
  );
}

/** A timestamp's day. */

/** A card of Snapshots for each linked source. */
function Snapshots({ artist }: { artist: Artist }) {
  const snapshots = useQuery(listArtistSnapshotsOptions({ path: { id: artist.id } }));
  const linked = sources.filter((source) => linkOf(artist, source));
  if (linked.length === 0) {
    return (
      <Card icon={Database} title="Snapshots">
        <Text muted>Link this Artist to Discogs or MusicBrainz to keep what they say of it.</Text>
      </Card>
    );
  }
  return (
    <Stack>
      {snapshots.isError && (
        <Notice
          tone="danger"
          title="Couldn't load the Snapshots"
          actions={<RetryButton onClick={() => void snapshots.refetch()} />}
        >
          {errorMessage(snapshots.error)}
        </Notice>
      )}
      {linked.map((source) => (
        <SourceSnapshots
          key={source}
          artist={artist}
          source={source}
          snapshots={snapshots.data?.snapshots.filter((s) => s.source === source)}
          failed={snapshots.isError}
        />
      ))}
    </Stack>
  );
}

/** A source's Snapshots of the Artist, with Fetch again, Pull where it has anything to, and each to delete. */
function SourceSnapshots({
  artist,
  source,
  snapshots,
  failed,
}: {
  artist: Artist;
  source: MetadataSource;
  snapshots: SnapshotInfo[] | undefined;
  /** They couldn't be loaded, which is said once, above the cards. */
  failed: boolean;
}) {
  const queryClient = useQueryClient();
  const [deleting, setDeleting] = useState<SnapshotInfo>();
  const name = sourceNames[source];
  const refetch = useMutation({
    ...refreshArtistSnapshotsMutation(),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: listArtistSnapshotsQueryKey({ path: { id: artist.id } }) });
      toast.success(`Fetched from ${name}`);
    },
    onError: (error) => toast.danger("Couldn't fetch it", { description: errorMessage(error) }),
  });
  const listed = snapshots ?? [];
  return (
    <Card
      icon={Database}
      title={name}
      description={source === "discogs" ? "Snapshots, with no type, area or dates to pull" : "Snapshots"}
      flush={listed.length > 0}
      actions={
        <>
          <Button
            size="sm"
            icon="retry"
            busy={refetch.isPending}
            onClick={() => refetch.mutate({ path: { id: artist.id }, body: { source } })}
          >
            Fetch again
          </Button>
          {source === "musicbrainz" && (
            <Button size="sm" icon={CloudDownload} link={<Link to="/artists/$id/pull" params={{ id: String(artist.id) }} />}>
              Pull…
            </Button>
          )}
        </>
      }
    >
      {listed.length > 0 ? (
        <ItemRows label={`${name} Snapshots`}>
          {listed.map((s) => (
            <ItemRow
              key={s.id}
              title={`Fetched ${day(s.fetched_at)}`}
              badges={s.latest ? <Badge>Newest</Badge> : undefined}
              onRemove={() => setDeleting(s)}
              removeLabel="Delete…"
            />
          ))}
        </ItemRows>
      ) : snapshots ? (
        <Text muted>Nothing fetched yet.</Text>
      ) : failed ? (
        <Text muted>They couldn't be loaded.</Text>
      ) : (
        <Skeleton />
      )}
      {deleting && (
        <DeleteSnapshot artist={artist} source={source} snapshot={deleting} done={() => setDeleting(undefined)} />
      )}
    </Card>
  );
}

/** Asks before deleting a Snapshot. */
function DeleteSnapshot({
  artist,
  source,
  snapshot,
  done,
}: {
  artist: Artist;
  source: MetadataSource;
  snapshot: SnapshotInfo;
  done: () => void;
}) {
  const queryClient = useQueryClient();
  const remove = useMutation({
    ...deleteArtistSnapshotMutation(),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: listArtistSnapshotsQueryKey({ path: { id: artist.id } }) });
      toast.success("Deleted the Snapshot");
      done();
    },
  });
  return (
    <Confirm
      open
      onOpenChange={(open) => !open && done()}
      danger
      title="Delete this Snapshot?"
      description={`What ${sourceNames[source]} said on ${day(snapshot.fetched_at)}. The Artist itself doesn't change. This can't be undone.`}
      notice={
        remove.error && (
          <Notice tone="danger" title="Couldn't delete it">
            {errorMessage(remove.error)}
          </Notice>
        )
      }
      action="Delete Snapshot"
      cancel="Cancel"
      busy={remove.isPending}
      onConfirm={() => remove.mutate({ path: { id: artist.id, snapshot_id: snapshot.id } })}
    />
  );
}

type LinksDraft = { mb: string; discogs: string };

const linksDraft = (artist: Artist): LinksDraft => ({
  mb: artist.musicbrainz_id ?? "",
  discogs: artist.discogs_id != null ? String(artist.discogs_id) : "",
});

const linksFields: ConflictField<LinksDraft>[] = (
  [
    ["discogs", "Discogs artist"],
    ["mb", "MusicBrainz artist"],
  ] as const
).map(([key, label]) => ({
  key,
  label,
  mono: true,
  get: (d) => d[key],
  put: (d, from) => ({ ...d, [key]: from[key] }),
  show: (d) => d[key],
}));

function LinksEditor({ artist, done }: { artist: Artist; done: () => void }) {
  const edit = useArtistEdit(artist, linksDraft, () => linksFields);
  const { draft, setDraft, start } = edit;
  const musicbrainz_id = parseMusicBrainzArtist(draft.mb);
  const discogs_id = parseDiscogsArtist(draft.discogs);
  return (
    <CardForm
      title="Links"
      edit={edit}
      dirty={draft.mb !== start.mb || draft.discogs !== start.discogs}
      // An ID another Artist has is a 409.
      onSave={() => edit.save((input) => ({ ...input, musicbrainz_id, discogs_id }), "Links saved", done)}
    >
      <ClashField label="Discogs artist" clash={edit.clash("discogs")}>
        <Field
          label="Discogs artist"
          hint="Its number, or paste its link from discogs.com."
          error={discogs_id === undefined ? "That isn't a Discogs artist number or a link to an artist." : undefined}
        >
          <TextField mono value={draft.discogs} onValueChange={(discogs) => setDraft((d) => ({ ...d, discogs }))} />
        </Field>
      </ClashField>
      <ClashField label="MusicBrainz artist" clash={edit.clash("mb")}>
        <Field
          label="MusicBrainz artist"
          hint="Its ID, or paste its link from musicbrainz.org."
          error={
            musicbrainz_id === undefined ? "That isn't a MusicBrainz artist ID or a link to an artist." : undefined
          }
        >
          <TextField mono value={draft.mb} onValueChange={(mb) => setDraft((d) => ({ ...d, mb }))} />
        </Field>
      </ClashField>
    </CardForm>
  );
}
