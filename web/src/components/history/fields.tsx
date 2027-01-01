// A Change's fields, old → new (#541): the object's own fields first, then
// its parts grouped, a Release's Media and Tracks as a Tracklist, a Copy's
// Discs and Photos, a Collection's Grants as Sharing. Values are stored as
// the object's `PUT` takes them (ids, Texts with their Variants, Artist
// credits by Artist id), so ids are named here from the lists the app
// already loads, and an Artist from its own page's query.

import { useQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import {
  Change as ChangedValue,
  ChangedField,
  Changes,
  Code,
  Disclosure,
  EmptyValue,
  Fact,
  Facts,
  ObjectLine,
  Stack,
  Subheading,
  Tag,
  Text,
  TextLink,
} from "kumimono";
import { ImageOff } from "lucide-react";
import { createContext, Fragment, type ReactNode, useContext, useMemo } from "react";

import type {
  ArtistType,
  Change,
  CollectionAccess,
  FieldChange,
  FollowsInput,
  MediumFormat,
  Packaging,
  ReleasePart,
  ReleaseStatus,
  ReleaseType,
  ScanSchedule,
  VerifySchedule,
} from "@/client";
import { getArtistOptions, listCopyPhotosOptions, listUsersOptions } from "@/client/@tanstack/react-query.gen";
import { accessLabel } from "@/components/collections/sharing";
import { useAgents, useMediaLibraries } from "@/components/jobs/hooks";
import { hoursText } from "@/components/media-libraries/mirrors";
import { scheduleText } from "@/components/media-libraries/schedules";
import { artistTypeNames } from "@/lib/artist-types";
import { pathText, useCollections, useLocations } from "@/lib/catalogue";
import { formatNames } from "@/lib/formats";
import { packagingNames, partsLine as comesWithLine, statusNames } from "@/lib/packaging";
import { releaseTypeNames } from "@/lib/release-types";
import { useUserNames } from "@/lib/user-names";

import { fieldName, machine, partFieldNames, partOf, trackLength, userGroupField } from "./words";

type Json = unknown;

/** The names of what the fields refer to by id. */
type Names = {
  location: (id: number) => string | undefined;
  collection: (id: number) => string | undefined;
  user: (id: number) => string | undefined;
  agent: (id: number) => string | undefined;
  library: (id: number) => string | undefined;
};

const NamesContext = createContext<Names | null>(null);

/** Loads the lists a History names ids from, once for the whole list. */
export function HistoryNames({ children }: { children: ReactNode }) {
  const locations = useLocations().byId;
  const collections = useCollections().byId;
  const users = useQuery(listUsersOptions()).data;
  const { nameOf } = useUserNames();
  const agents = useAgents();
  const libraries = useMediaLibraries();
  const names = useMemo<Names>(() => {
    const userNames = new Map((users ?? []).map((u) => [u.id, nameOf(u)]));
    return {
      location: (id) => {
        const l = locations.get(id);
        return l && pathText(l);
      },
      collection: (id) => collections.get(id)?.name,
      user: (id) => userNames.get(id),
      agent: (id) => agents.get(id)?.name,
      library: (id) => libraries.get(id)?.name,
    };
  }, [locations, collections, users, nameOf, agents, libraries]);
  return <NamesContext.Provider value={names}>{children}</NamesContext.Provider>;
}

function useNames(): Names {
  const names = useContext(NamesContext);
  if (!names) throw new Error("HistoryNames is missing");
  return names;
}

// Never a list: every array has an `entries` method, so a list's values
// (Excluded paths, disc IDs) were once read as a credit's, "none" (#1004).
function isText(v: Json): v is { original: string; variants: { tag: string; value: string }[] } {
  return !!v && typeof v === "object" && !Array.isArray(v) && "original" in v;
}

function isCredit(
  v: Json,
): v is { entries: { artist_id: number; credited_name: { original: string } | null; join_phrase: string }[] } {
  return !!v && typeof v === "object" && !Array.isArray(v) && Array.isArray((v as { entries?: unknown }).entries);
}

/** A Text as stored: its Original, then each Variant with its tag. */
function TextValue({ text }: { text: { original: string; variants: { tag: string; value: string }[] } }) {
  return (
    <>
      {text.original}
      {text.variants.map((v) => (
        <Fragment key={v.tag}>
          {" "}
          <Tag mono>{v.tag}</Tag> {v.value}
        </Fragment>
      ))}
    </>
  );
}

/** An Artist's name, from its page's query: "an Artist since removed" once it's gone. */
function ArtistName({ id }: { id: number }) {
  const artist = useQuery({ ...getArtistOptions({ path: { id } }), staleTime: 5 * 60_000, retry: false });
  if (artist.data) {
    return (
      <TextLink plain link={<Link to="/artists/$id" params={{ id }} />}>
        {artist.data.name.display.value}
      </TextLink>
    );
  }
  return <EmptyValue>{artist.isError ? "an Artist since removed" : "…"}</EmptyValue>;
}

/** An Artist credit: each Artist, after the name it's credited as if that's another, then its joining phrase. */
function CreditValue({ credit }: { credit: { entries: { artist_id: number; credited_name: { original: string } | null; join_phrase: string }[] } }) {
  if (!credit.entries.length) return <EmptyValue />;
  return credit.entries.map((e, i) => (
    <Fragment key={i}>
      {e.credited_name ? (
        <>
          {e.credited_name.original} (<ArtistName id={e.artist_id} />)
        </>
      ) : (
        <ArtistName id={e.artist_id} />
      )}
      {e.join_phrase}
    </Fragment>
  ));
}

/** Whether there's nothing to show: the Kit draws a dash for a field without a value. */
function isEmpty(value: Json): boolean {
  return value == null || value === "" || (Array.isArray(value) && value.length === 0);
}

/** One field's value, as the User reads it. A machine field's is in mono where it's shown (`machine`). */
export function Value({ field, value }: { field: string; value: Json }): ReactNode {
  const names = useNames();
  if (isEmpty(value)) return <EmptyValue />;
  const named = (name: string | undefined, gone: string) => name || <EmptyValue>{gone}</EmptyValue>;
  const id = typeof value === "number" ? value : NaN;
  const part = partOf(field)?.[0];
  if (part === "grant" || part === "user_group_grant") return accessLabel[value as CollectionAccess] ?? String(value);
  if (part === "disc") return value === "missing" ? "Missing" : <Tag mono>{String(value)}</Tag>;
  switch (field) {
    case "location_id":
    case "parent_id":
      return named(names.location(id), "a deleted Location");
    case "collection_id":
      return named(names.collection(id), "another Collection");
    case "owner_id":
      return named(names.user(id), "a removed User");
    case "agent_id":
      return named(names.agent(id), "a removed Agent");
    case "default_media_library_id":
      return named(names.library(id), "a deleted Media library");
    case "release_id":
      return (
        <TextLink plain link={<Link to="/releases/$id" params={{ id }} />}>
          Release {id}
        </TextLink>
      );
    case "discogs_folder_id":
      return `Folder ${String(value)}`;
    case "household_access":
      return accessLabel[value as CollectionAccess] ?? String(value);
    case "release_type":
      return releaseTypeNames[value as ReleaseType] ?? String(value);
    case "kind":
      return value === "digital" ? "Digital" : "Physical";
    case "sleeve_condition":
      return <Tag mono>{String(value)}</Tag>;
    case "format":
      return formatNames[value as MediumFormat] ?? String(value);
    case "length_ms":
      return <Code>{trackLength(Number(value))}</Code>;
    case "trash_retention_days":
      return Number(value) === 1 ? "1 day" : `${String(value)} days`;
    case "medium_id":
      return "another Medium";
    case "packaging":
      return packagingNames[value as Packaging] ?? String(value);
    case "status":
      return statusNames[value as ReleaseStatus] ?? String(value);
    case "artist_type":
      return artistTypeNames[value as ArtistType] ?? String(value);
    case "comes_with":
    case "missing_parts":
      return comesWithLine(value as ReleasePart[]);
    case "labels":
      return entriesOf(field, value)
        .map((entry) => entry.text)
        .join("; ");
    case "scan_schedule":
    case "verify_schedule":
      return scheduleText(value as ScanSchedule | VerifySchedule);
    case "follows": {
      const f = value as Pick<FollowsInput, "source_media_library_id" | "max_mbit_per_second" | "copying_hours">;
      return [
        names.library(f.source_media_library_id) ?? "a deleted Media library",
        f.max_mbit_per_second != null && `at most ${f.max_mbit_per_second} Mbit/s`,
        f.copying_hours && `copying from ${hoursText(f.copying_hours)}`,
      ]
        .filter(Boolean)
        .join(", ");
    }
    case "import_filter": {
      const f = value as { formats?: string[]; folder_ids?: number[] };
      const parts = [
        f.formats?.length ? `Formats: ${f.formats.join(", ")}` : "Every Format",
        f.folder_ids?.length ? `${f.folder_ids.length} folders` : "every folder",
      ];
      return parts.join(" · ");
    }
  }
  if (isText(value)) return <TextValue text={value} />;
  if (isCredit(value)) return <CreditValue credit={value} />;
  if (typeof value === "boolean") return value ? "Yes" : "No";
  if (Array.isArray(value)) return value.map(String).join(", ");
  if (typeof value === "object") return <Code>{JSON.stringify(value)}</Code>;
  return String(value);
}

/** A list field's entry: a key to compare it by, its words, and how it's drawn. */
type Entry = { key: string; text: string; node: ReactNode };

/** The fields that are plain lists, whose changes are what was added and removed (#873). */
const listed = new Set(["labels", "genres", "excluded_paths", "disc_ids", "isrcs"]);

function entriesOf(field: string, value: Json): Entry[] {
  if (!Array.isArray(value)) return [];
  if (field === "labels") {
    return (value as { label: string | null; catalogue_number: string | null }[]).map((entry) => ({
      key: JSON.stringify([entry.label ?? null, entry.catalogue_number ?? null]),
      text: [entry.label, entry.catalogue_number].filter(Boolean).join(" "),
      node: (
        <>
          {entry.label}
          {entry.label && entry.catalogue_number && " "}
          {entry.catalogue_number && <Code>{entry.catalogue_number}</Code>}
        </>
      ),
    }));
  }
  return value.map(String).map((text) => ({
    key: field === "genres" ? text.toLowerCase() : text,
    text,
    node: machine.has(field) ? <Code>{text}</Code> : text,
  }));
}

/** One row of the diff: what it was, then what it became. */
type Row = { key: string; label: string; field: string; old: Json; new: Json };

function FieldRow({ row }: { row: Row }) {
  const { label, field, old, new: neu } = row;
  if (listed.has(field) && (Array.isArray(old) || Array.isArray(neu))) {
    const before = entriesOf(field, old);
    const after = entriesOf(field, neu);
    const added = after.filter((e) => !before.some((o) => o.key === e.key));
    const removed = before.filter((o) => !after.some((e) => e.key === o.key));
    if (added.length || removed.length) {
      return <ChangedField label={label} added={added.map((e) => e.node)} removed={removed.map((e) => e.node)} />;
    }
    // The same entries in another order: the first is the main one.
    const words = (entries: Entry[]) => entries.map((e) => e.text).join(", ");
    const main = { labels: "Main label", genres: "main Genre" }[field];
    const reordered = main && before[0]?.key !== after[0]?.key;
    return (
      <ChangedField
        label={label}
        from={words(before)}
        to={`${words(after)}${reordered ? ` (reordered: ${after[0].text} is now the ${main})` : ""}`}
      />
    );
  }
  return (
    <ChangedField
      label={label}
      from={isEmpty(old) ? undefined : <Value field={field} value={old} />}
      to={isEmpty(neu) ? undefined : <Value field={field} value={neu} />}
      mono={machine.has(field)}
    />
  );
}

type Obj = Record<string, Json>;

/** A Medium's position, from the Change's own Media fields or the Release as it is now. */
function mediumPositions(fields: FieldChange[], media?: { id: number; position: number }[]): Map<number, number> {
  const map = new Map((media ?? []).map((m) => [m.id, m.position]));
  for (const f of fields) {
    const part = partOf(f.field);
    if (part?.[0] !== "medium") continue;
    const pos = ((f.new ?? f.old) as Obj | null)?.position;
    if (typeof pos === "number" && !map.has(part[1])) map.set(part[1], pos);
  }
  return map;
}

/** "Track 1-3" (Medium 1, number 3), or "Track 3" when its Medium isn't known. */
function trackName(track: Obj, positions: Map<number, number>): string {
  const medium = positions.get(track.medium_id as number);
  const number = (track.number as string | null) || String(track.position);
  return medium != null ? `Track ${medium}-${number}` : `Track ${number}`;
}

/** A whole part added or removed, in one line: "Coda (reprise) · 2:41". */
function partSummary(part: string, value: Obj): string {
  const title = isText(value.title) ? value.title.original : undefined;
  const bits =
    part === "medium"
      ? [formatNames[value.format as MediumFormat] ?? String(value.format), title]
      : [title, typeof value.length_ms === "number" && trackLength(value.length_ms)];
  return bits.filter(Boolean).join(" · ");
}

/** A Copy's Photo added, removed or recaptioned, with its thumbnail while it's still there. */
function PhotoChange({ copyId, photoId, old, neu }: { copyId: number; photoId: number; old: Obj | null; neu: Obj | null }) {
  const photos = useQuery(listCopyPhotosOptions({ path: { id: copyId } }));
  const thumbnail = photos.data?.find((p) => p.id === photoId)?.thumbnails.small;
  const caption = (photo: Obj) => (isEmpty(photo.caption) ? undefined : String(photo.caption));
  return (
    <ObjectLine
      picture={{ image: thumbnail ? { src: thumbnail } : undefined, placeholder: ImageOff }}
      title={old && neu ? "Photo · caption" : neu ? "Photo added" : "Photo removed"}
      description={
        old && neu ? (
          <ChangedValue from={caption(old)} to={caption(neu)} />
        ) : neu ? (
          caption(neu)
        ) : (
          [old && caption(old), "Its image isn't kept"].filter(Boolean).join(" · ")
        )
      }
    />
  );
}

/** A Change's own fields' rows, and its parts' in groups. */
function groupsOf(change: Change, names: Names, media?: { id: number; position: number }[]) {
  const own: Row[] = [];
  const groups = new Map<string, ReactNode[]>();
  const positions = mediumPositions(change.fields, media);
  const add = (group: string, node: ReactNode) => groups.set(group, [...(groups.get(group) ?? []), node]);
  for (const f of change.fields) {
    const part = partOf(f.field);
    if (!part) {
      own.push({ key: f.field, label: fieldName(change.object, f.field), field: f.field, old: f.old, new: f.new });
      continue;
    }
    const [kind, id] = part;
    const old = f.old as Obj | null;
    const neu = f.new as Obj | null;
    const row = (label: string) => <FieldRow key={f.field} row={{ key: f.field, label, field: f.field, old, new: neu }} />;
    if (kind === "medium" || kind === "track") {
      const name =
        kind === "medium"
          ? `Medium ${String(((neu ?? old) as Obj).position)}`
          : trackName((neu ?? old) as Obj, positions);
      if (old && neu) {
        for (const sub of Object.keys({ ...old, ...neu })) {
          if (JSON.stringify(old[sub]) === JSON.stringify(neu[sub])) continue;
          const key = `${f.field}.${sub}`;
          const label = `${name} · ${partFieldNames[sub] ?? sub}`;
          add("Tracklist", <FieldRow key={key} row={{ key, label, field: sub, old: old[sub], new: neu[sub] }} />);
        }
      } else {
        add(
          "Tracklist",
          <ChangedField
            key={f.field}
            label={name}
            added={neu ? [partSummary(kind, neu)] : undefined}
            removed={old ? [partSummary(kind, old)] : undefined}
          />,
        );
      }
    } else if (kind === "disc") {
      add("Discs", row(`Disc of Medium ${positions.get(id) ?? ""}`.trim()));
    } else if (kind === "pressing") {
      const name = `Disc of Medium ${positions.get(id) ?? ""}`.trim();
      for (const sub of Object.keys({ ...old, ...neu })) {
        if (JSON.stringify(old?.[sub]) === JSON.stringify(neu?.[sub]) || (isEmpty(old?.[sub]) && isEmpty(neu?.[sub]))) continue;
        const key = `${f.field}.${sub}`;
        const label = `${name} · ${partFieldNames[sub] ?? sub}`;
        add("Pressing details", <FieldRow key={key} row={{ key, label, field: sub, old: old?.[sub], new: neu?.[sub] }} />);
      }
    } else if (kind === "photo") {
      add("Photos", <PhotoChange key={f.field} copyId={change.object_id} photoId={id} old={old} neu={neu} />);
    } else if (kind === "grant") {
      const access = (value: Json) => (isEmpty(value) ? "no access of their own" : <Value field={f.field} value={value} />);
      add(
        "Sharing",
        <ChangedField key={f.field} label={names.user(id) ?? "A removed User"} from={access(f.old)} to={access(f.new)} />,
      );
    } else if (kind === "user_group_grant") {
      const access = (value: Json) => (isEmpty(value) ? "no access of its own" : <Value field={f.field} value={value} />);
      add(
        "Sharing",
        <ChangedField key={f.field} label={userGroupField(f.name)} from={access(f.old)} to={access(f.new)} />,
      );
    } else {
      add("Other", row(f.field));
    }
  }
  return { own, groups: [...groups] };
}

/** A whole object's fields, of one made or deleted. */
function EveryField({ change, deleted }: { change: Change; deleted: boolean }) {
  const { own, parts } = fieldsOf(change, deleted);
  return (
    <Facts>
      {own.map((f) => (
        <Fact key={f.field} label={fieldName(change.object, f.field)} mono={machine.has(f.field)}>
          <Value field={f.field} value={deleted ? f.old : f.new} />
        </Fact>
      ))}
      {parts.length > 0 && <Fact label="Parts">{partsLine(parts)}</Fact>}
    </Facts>
  );
}

/** The fields an object made has, or one deleted had: its own, and its parts. */
function fieldsOf(change: Change, deleted: boolean) {
  const fields = change.fields.filter((f) => (deleted ? f.old : f.new) != null);
  return { own: fields.filter((f) => !partOf(f.field)), parts: fields.filter((f) => partOf(f.field)) };
}

/**
 * A Change's fields as old → new. A creation shows a line and every field
 * behind "Show every field"; a deletion shows the final state.
 */
export function ChangeFields({
  change,
  media,
}: {
  change: Change;
  /** The Release's Media now, to name Tracks by their Medium. */
  media?: { id: number; position: number }[];
}) {
  const names = useNames();
  if (change.action === "deleted") {
    return (
      <Stack gap="related">
        <Text size="small" muted>
          As it was:
        </Text>
        <EveryField change={change} deleted />
      </Stack>
    );
  }
  if (change.action === "created") {
    const { own, parts } = fieldsOf(change, false);
    return (
      <Stack gap="title">
        <Text size="small" muted>
          With {own.length === 1 ? "1 field" : `${own.length} fields`}
          {parts.length > 0 && `, ${partsLine(parts)}`}
        </Text>
        <Disclosure label="Show every field">
          <EveryField change={change} deleted={false} />
        </Disclosure>
      </Stack>
    );
  }
  const { own, groups } = groupsOf(change, names, media);
  return (
    <Stack gap="related">
      {own.length > 0 && (
        <Changes>
          {own.map((row) => (
            <FieldRow key={row.key} row={row} />
          ))}
        </Changes>
      )}
      {groups.map(([name, rows]) => (
        <Stack key={name} gap="related">
          <Subheading level={4}>{name}</Subheading>
          {name === "Photos" ? rows : <Changes>{rows}</Changes>}
        </Stack>
      ))}
    </Stack>
  );
}

/** "2 Media, 21 Tracks", "1 Photo", "3 Grants". */
function partsLine(parts: FieldChange[]): string {
  const counts = new Map<string, number>();
  for (const f of parts) {
    const kind = partOf(f.field)![0];
    counts.set(kind, (counts.get(kind) ?? 0) + 1);
  }
  const names: Record<string, [string, string]> = {
    medium: ["Medium", "Media"],
    track: ["Track", "Tracks"],
    disc: ["Disc", "Discs"],
    photo: ["Photo", "Photos"],
    pressing: ["Disc's Pressing details", "Discs' Pressing details"],
    grant: ["User", "Users"],
    user_group_grant: ["User group", "User groups"],
  };
  return [...counts]
    .map(([kind, n]) => `${n} ${(names[kind] ?? [kind, kind])[n === 1 ? 0 : 1]}`)
    .join(", ");
}
