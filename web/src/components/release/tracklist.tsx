// The Tracklist section: each Medium with its Tracks. Edit changes the
// Media and Tracks themselves (titles, numbers, lengths, own credits, order,
// adding and removing); "Variants for all Tracks" edits every Track title's
// Variants in one grid, a column per tag.
//
// Media and Tracks keep their ids through an edit, so the Discs and images
// that refer to them stay. Removing a Medium that Copies have Discs of is
// refused by the server (409), whose message the form shows.

import {
  Button,
  ClashField,
  Code,
  EditCard,
  Field,
  FieldGrid,
  FieldGroups,
  FieldPair,
  FieldTable,
  ItemRow,
  ItemRowGroup,
  ItemRows,
  Row,
  SearchMenu,
  type SearchMenuGroup,
  Select,
  Stack,
  Text,
  TextField,
} from "kumimono";
import { ListMusic, Plus } from "lucide-react";
import { useState } from "react";

import type {
  Medium,
  MediumFormat,
  MediumInputWritable,
  Release,
  TextWritable,
  Track,
  TrackInputWritable,
} from "@/client";
import {
  creditDraft,
  CreditEditor,
  type CreditDraft,
  creditInputOf,
  creditKey,
  CreditLine,
  emptyCredit,
  showCredit,
} from "@/components/release/credit";
import { CardForm, type ConflictField, moved, showText, useCardEdit } from "@/components/release/editing";
import { formatLength, mediumLength, parseLength, textInput } from "@/components/release/input";
import {
  cleanText,
  noTag,
  tagChoices,
  textProblem,
  useTagSuggestions,
  VariantField,
  VariantRows,
} from "@/components/release/variant-field";
import { formatNames, formats } from "@/lib/formats";

export function TracklistSection({ release }: { release: Release }) {
  const media = release.media;
  return (
    <EditCard
      icon={ListMusic}
      title="Tracklist"
      flush={media.length > 0}
      editor={(close) => <TracklistEditor release={release} done={close} />}
      other={
        media.some((m) => m.tracks.length > 0)
          ? {
              title: "Variants for all Tracks",
              label: "Edit Variants",
              editor: (close) => <VariantsGrid release={release} done={close} />,
            }
          : undefined
      }
    >
      {media.length === 0 ? (
        <Text muted>No Media yet. Edit the Tracklist to add them, or pull it from a source.</Text>
      ) : (
        <ItemRows label="Tracklist">
          {media.map((medium) => (
            <MediumView key={medium.id} medium={medium} count={media.length} />
          ))}
        </ItemRows>
      )}
    </EditCard>
  );
}

export function mediumName(medium: Pick<Medium, "position" | "title">): string {
  return medium.title ? `Medium ${medium.position} · ${medium.title.display.value}` : `Medium ${medium.position}`;
}

function MediumView({ medium, count }: { medium: Medium; count: number }) {
  const length = mediumLength(medium);
  const line = [
    count > 1 || medium.title ? mediumName(medium) : undefined,
    formatNames[medium.format],
    `${medium.tracks.length} ${medium.tracks.length === 1 ? "Track" : "Tracks"}`,
    length !== undefined ? formatLength(length) : undefined,
  ]
    .filter(Boolean)
    .join(" · ");
  return (
    <ItemRowGroup title={line}>
      {medium.tracks.map((track) => (
        <ItemRow
          key={track.id}
          plain
          title={`${track.number}. ${track.title.display.value}`}
          description={track.title.display.tag ? track.title.original : undefined}
          detail={formatLength(track.length_ms)}
        >
          {track.artist_credit ? <CreditLine credit={track.artist_credit} /> : null}
        </ItemRow>
      ))}
      {medium.tracks.length === 0 && <ItemRow title="No Tracks yet" description="Edit the Tracklist to add them" />}
      {/* A row of its own: the heading is in capitals, which would change it. */}
      {medium.disc_ids.length > 0 && (
        <ItemRow
          title={medium.disc_ids.length === 1 ? "Disc ID" : "Disc IDs"}
          description={<Code>{medium.disc_ids.join(", ")}</Code>}
        />
      )}
    </ItemRowGroup>
  );
}

// ---- Editing the Media and Tracks

let nextKey = 0;
const key = () => `new-${nextKey++}`;

type TrackDraft = {
  key: string;
  id?: number;
  /** Blank follows the Track's place. */
  number: string;
  title: TextWritable;
  length: string;
  credit: CreditDraft | null;
};

type MediumDraft = {
  key: string;
  id?: number;
  title: TextWritable | null;
  format: MediumFormat;
  disc_ids: string[];
  tracks: TrackDraft[];
};

function trackDraft(track: Track): TrackDraft {
  return {
    key: `t${track.id}`,
    id: track.id,
    number: track.number === String(track.position) ? "" : track.number,
    title: textInput(track.title),
    length: formatLength(track.length_ms),
    credit: track.artist_credit ? creditDraft(track.artist_credit) : null,
  };
}

function mediumDraft(medium: Medium): MediumDraft {
  return {
    key: `m${medium.id}`,
    id: medium.id,
    title: medium.title ? textInput(medium.title) : null,
    format: medium.format,
    disc_ids: medium.disc_ids,
    tracks: medium.tracks.map(trackDraft),
  };
}

const newTrack = (): TrackDraft => ({
  key: key(),
  number: "",
  title: { original: "", variants: [] },
  length: "",
  credit: null,
});

/** A Track's own fields, as compared after a refused save. */
const trackValue = (t: TrackDraft) => ({
  number: t.number,
  title: t.title,
  length: t.length,
  credit: t.credit ? creditKey(t.credit) : null,
});

function showTrack(t: TrackDraft): string {
  return [
    (t.number ? `${t.number}. ` : "") + showText(t.title),
    t.length || undefined,
    t.credit ? showCredit(t.credit) : undefined,
  ]
    .filter(Boolean)
    .join(" · ");
}

const findTrack = (media: MediumDraft[], id: number) =>
  media.flatMap((m) => m.tracks).find((t) => t.id === id);

const structure = (media: MediumDraft[]) => JSON.stringify(media.map((m) => [m.id, m.tracks.map((t) => t.id)]));

/** The whole tracklist as one field: when Media or Tracks were added, removed or moved. */
const wholeTracklist: ConflictField<MediumDraft[]> = {
  key: "tracklist",
  label: "Media and Tracks",
  get: (media) => media.map((m) => ({ id: m.id, title: m.title, format: m.format, tracks: m.tracks.map((t) => [t.id, trackValue(t)]) })),
  put: (_, from) => from,
  show: (media) => {
    const tracks = media.flatMap((m) => m.tracks);
    const names = tracks.slice(0, 6).map((t) => t.title.original).join(", ");
    return `${media.length} ${media.length === 1 ? "Medium" : "Media"}, ${tracks.length} ${tracks.length === 1 ? "Track" : "Tracks"}: ${names}${tracks.length > 6 ? ", …" : ""}`;
  },
};

/**
 * The Tracklist's fields after a refused save: each Medium's title and each
 * Track, by id, while neither the other save nor this edit has a different
 * set or order of them; otherwise the whole tracklist is one field.
 */
function tracklistFields(start: MediumDraft[], theirs: MediumDraft[], mine: MediumDraft[]): ConflictField<MediumDraft[]>[] {
  if (structure(start) !== structure(theirs)) return [wholeTracklist];
  const fields: ConflictField<MediumDraft[]>[] = [];
  theirs.forEach((medium, mi) => {
    const id = medium.id!;
    fields.push({
      key: `m${id}`,
      label: `Medium ${mi + 1}, title`,
      get: (media) => {
        const m = media.find((x) => x.id === id);
        return m ? (m.title ?? null) : undefined;
      },
      put: (media, from) => {
        const title = from.find((x) => x.id === id)?.title ?? null;
        return media.map((m) => (m.id === id ? { ...m, title } : m));
      },
      show: (media) => showText(media.find((x) => x.id === id)?.title ?? null),
    });
    fields.push({
      key: `mf${id}`,
      label: `Medium ${mi + 1}, Format`,
      get: (media) => media.find((x) => x.id === id)?.format,
      put: (media, from) => {
        const format = from.find((x) => x.id === id)?.format;
        return format ? media.map((m) => (m.id === id ? { ...m, format } : m)) : media;
      },
      show: (media) => {
        const format = media.find((x) => x.id === id)?.format;
        return format ? formatNames[format] : "";
      },
    });
    medium.tracks.forEach((track, ti) => {
      const trackId = track.id!;
      fields.push({
        key: `t${trackId}`,
        label: `Medium ${mi + 1}, Track ${ti + 1}`,
        get: (media) => {
          const t = findTrack(media, trackId);
          return t ? trackValue(t) : undefined;
        },
        put: (media, from) => {
          const theirsTrack = findTrack(from, trackId);
          if (!theirsTrack) return media;
          return media.map((m) => ({
            ...m,
            tracks: m.tracks.map((t) => (t.id === trackId ? { ...theirsTrack, key: t.key } : t)),
          }));
        },
        show: (media) => {
          const t = findTrack(media, trackId);
          return t ? showTrack(t) : "";
        },
      });
    });
  });
  // A field they changed that this edit removed can't be picked on its own.
  const lost = fields.some((f) => JSON.stringify(f.get(theirs)) !== JSON.stringify(f.get(start)) && f.get(mine) === undefined);
  return lost ? [wholeTracklist] : fields;
}

/** What a closed Track row says is wrong with its Variants or its own credit. */
function moreProblem(track: TrackDraft): string | undefined {
  const variants = track.title.variants.length > 0 ? textProblem(track.title, "The title", false) : undefined;
  const credit = track.credit ? creditInputOf(track.credit) : undefined;
  return variants ?? (typeof credit === "string" ? credit : undefined);
}

function TracklistEditor({ release, done }: { release: Release; done: () => void }) {
  const edit = useCardEdit(release, (r) => r.media.map(mediumDraft), tracklistFields);
  const { draft: media, setDraft: setMedia, start } = edit;
  const [problem, setProblem] = useState<string>();

  const setMedium = (i: number, change: Partial<MediumDraft>) =>
    setMedia((all) => all.map((m, j) => (j === i ? { ...m, ...change } : m)));

  const submit = () => {
    const body: MediumInputWritable[] = [];
    for (const [mi, medium] of media.entries()) {
      const tracks: TrackInputWritable[] = [];
      for (const [ti, track] of medium.tracks.entries()) {
        const credit = track.credit ? creditInputOf(track.credit) : null;
        // The fields say so, and stop the save before this.
        if (typeof credit === "string") return setProblem(`Medium ${mi + 1}, Track ${ti + 1}: ${credit}`);
        tracks.push({
          id: track.id ?? null,
          position: ti + 1,
          number: track.number.trim() || null,
          title: cleanText(track.title),
          length_ms: parseLength(track.length) ?? null,
          artist_credit: credit,
        });
      }
      body.push({
        id: medium.id ?? null,
        position: mi + 1,
        title: medium.title && medium.title.original.trim() ? cleanText(medium.title) : null,
        format: medium.format,
        disc_ids: medium.disc_ids,
        tracks,
      });
    }
    setProblem(undefined);
    edit.save((input) => ({ ...input, media: body }), "Tracklist saved", done);
  };

  return (
    <CardForm
      title="Tracklist"
      edit={edit}
      dirty={JSON.stringify(media) !== JSON.stringify(start)}
      problem={problem}
      onSave={submit}
    >
      <ClashField label="Media and Tracks" clash={edit.clash("tracklist")}>
        <FieldGroups
          label="Media"
          item="Medium"
          rows={media}
          rowKey={(medium) => medium.key}
          onAdd={() =>
            setMedia([
              ...media,
              { key: key(), title: null, format: media.at(-1)?.format ?? "cd", disc_ids: [], tracks: [newTrack()] },
            ])
          }
          onRemove={(index) => setMedia(media.filter((_, i) => i !== index))}
          onMove={(from, to) => setMedia(moved(media, from, to))}
        >
          {(medium, mi) => (
            <>
              <FieldPair>
                <ClashField label={`Medium ${mi + 1}, title`} clash={edit.clash(`m${medium.id}`)}>
                  <VariantField
                    checked
                    label="Title"
                    required={false}
                    value={medium.title ?? { original: "", variants: [] }}
                    onChange={(title) => setMedium(mi, { title: title.original || title.variants.length ? title : null })}
                  />
                </ClashField>
                <ClashField label={`Medium ${mi + 1}, Format`} clash={edit.clash(`mf${medium.id}`)}>
                  <Field label="Format">
                    <Select
                      value={medium.format}
                      onValueChange={(format) => format && setMedium(mi, { format: format as MediumFormat })}
                      options={formats.map((format) => ({ value: format, label: formatNames[format] }))}
                    />
                  </Field>
                </ClashField>
              </FieldPair>
              {medium.tracks.map((track, ti) => {
                const clash = edit.clash(`t${track.id}`);
                return clash ? (
                  <ClashField key={track.key} label={`Medium ${mi + 1}, Track ${ti + 1}`} clash={clash}>
                    <Text strong>
                      Track {ti + 1} · {track.title.original}
                    </Text>
                  </ClashField>
                ) : null;
              })}
              <TrackTable
                release={release}
                tracks={medium.tracks}
                onChange={(tracks) => setMedium(mi, { tracks })}
              />
            </>
          )}
        </FieldGroups>
      </ClashField>
    </CardForm>
  );
}

function TrackTable({
  release,
  tracks,
  onChange,
}: {
  release: Release;
  tracks: TrackDraft[];
  onChange: (tracks: TrackDraft[]) => void;
}) {
  const set = (index: number, change: Partial<TrackDraft>) =>
    onChange(tracks.map((track, i) => (i === index ? { ...track, ...change } : track)));
  return (
    <FieldTable
      label="Tracks"
      item="Track"
      rows={tracks}
      rowKey={(track) => track.key}
      columns={[
        {
          label: "No.",
          width: "sm",
          field: (track, i) => (
            <TextField
              mono
              placeholder={String(i + 1)}
              value={track.number}
              onValueChange={(number) => set(i, { number })}
            />
          ),
        },
        {
          label: "Title",
          error: (track) => (track.title.original.trim() ? undefined : "Give this Track a title."),
          field: (track, i) => (
            <TextField
              value={track.title.original}
              onValueChange={(original) => set(i, { title: { ...track.title, original } })}
            />
          ),
        },
        {
          label: "Length",
          width: "md",
          error: (track) =>
            parseLength(track.length) === undefined ? "Write the length as 4:12, or leave it blank." : undefined,
          field: (track, i) => (
            <TextField
              mono
              placeholder="0:00"
              value={track.length}
              onValueChange={(length) => set(i, { length })}
            />
          ),
        },
      ]}
      phoneRow={(track, i) => ({
        lead: track.number || String(i + 1),
        title: track.title.original,
        detail: track.length,
      })}
      moreLabel="Variants and credit"
      moreError={moreProblem}
      more={(track, i) => (
        <>
          <VariantRows
            label={`Track ${i + 1}, Variants`}
            value={track.title}
            onChange={(title) => set(i, { title })}
          />
          {track.credit ? (
            <Stack gap="related">
              <Row
                end={
                  <Button icon="undo" size="sm" onClick={() => set(i, { credit: null })}>
                    Use the Release's credit
                  </Button>
                }
              >
                <Text strong>Own Artist credit</Text>
              </Row>
              <CreditEditor value={track.credit} onChange={(credit) => set(i, { credit })} />
            </Stack>
          ) : (
            <Row>
              <Button
                icon={Plus}
                size="sm"
                onClick={() =>
                  set(i, { credit: release.artist_credit ? creditDraft(release.artist_credit) : emptyCredit() })
                }
              >
                Give it its own Artist credit
              </Button>
            </Row>
          )}
        </>
      )}
      onAdd={() => onChange([...tracks, newTrack()])}
      onRemove={(index) => onChange(tracks.filter((_, i) => i !== index))}
      onMove={(from, to) => onChange(moved(tracks, from, to))}
    />
  );
}

// ---- Variants for all Tracks

/** Every tag a Track (or Medium) title has a Variant in, sorted. */
function tagsOf(release: Release): string[] {
  const tags = new Set<string>();
  for (const medium of release.media) {
    for (const v of medium.title?.variants ?? []) tags.add(v.tag);
    for (const track of medium.tracks) for (const v of track.title.variants) tags.add(v.tag);
  }
  return [...tags].sort();
}

type Cells = Record<string, Record<string, string>>;

function cellsOf(release: Release): Cells {
  const cells: Cells = {};
  for (const medium of release.media) {
    for (const track of medium.tracks) {
      cells[track.id] = Object.fromEntries(track.title.variants.map((v) => [v.tag, v.value]));
    }
  }
  return cells;
}

type GridDraft = { tags: string[]; cells: Cells };

const gridDraft = (release: Release): GridDraft => {
  const tags = tagsOf(release);
  return { tags: tags.length ? tags : ["ja-Latn"], cells: cellsOf(release) };
};

/** The Variants the grid would save, Track by Track. */
const gridValue = ({ tags, cells }: GridDraft) =>
  Object.keys(cells)
    .sort()
    .map((id) => [id, tags.map((tag) => [tag, (cells[id]?.[tag] ?? "").trim()]).filter(([, v]) => v !== "")]);

/** The grid as one field after a refused save. */
const gridFields: ConflictField<GridDraft>[] = [
  {
    key: "variants",
    label: "Track Variants",
    get: gridValue,
    put: (_, from) => from,
    show: (d) => {
      const count = gridValue(d).reduce((n, [, vs]) => n + (vs as unknown[]).length, 0);
      return `${count} ${count === 1 ? "Variant" : "Variants"} in ${d.tags.join(", ")}`;
    },
  },
];

function VariantsGrid({ release, done }: { release: Release; done: () => void }) {
  const edit = useCardEdit(release, gridDraft, () => gridFields);
  const { draft, setDraft, start } = edit;
  const { tags, cells } = draft;
  const [typed, setTyped] = useState("");
  const choices = tagChoices(useTagSuggestions(), typed, tags);
  const addTag = (tag: string) => setDraft((d) => ({ ...d, tags: [...d.tags, tag] }));
  const tagItem = (choice: { value: string; label: string; disabled: boolean }) => ({
    ...choice,
    onSelect: () => addTag(choice.value),
  });
  const tagGroups: SearchMenuGroup[] = [{ heading: "Suggested", items: choices.tags.map(tagItem) }];
  if (choices.own) tagGroups.push({ fixed: true, items: [tagItem(choices.own)] });

  const submit = () =>
    edit.save(
      (input) => ({
        ...input,
        media: (input.media ?? []).map((medium) => ({
          ...medium,
          tracks: (medium.tracks ?? []).map((track) => ({
            ...track,
            title: {
              original: track.title.original,
              variants: tags
                .map((tag) => ({ tag, value: (cells[track.id!]?.[tag] ?? "").trim() }))
                .filter((v) => v.value !== ""),
            },
          })),
        })),
      }),
      "Track Variants saved",
      done,
    );

  return (
    <CardForm
      title="Track Variants"
      edit={edit}
      dirty={JSON.stringify(gridValue(draft)) !== JSON.stringify(gridValue(start))}
      onSave={submit}
    >
      <Text size="small" muted>
        One column per tag. A blank cell is no Variant; removing a column removes its Variants from every Track.
      </Text>
      <ClashField label="Track Variants" clash={edit.clash("variants")}>
        <FieldGrid
          label="Variants for all Tracks"
          rows={release.media.flatMap((medium) => medium.tracks.map((track) => ({ medium, track })))}
          rowKey={({ track }) => String(track.id)}
          rowLead={({ track }) => track.number}
          rowTitle={({ track }) => track.title.original}
          rowGroup={release.media.length > 1 ? ({ medium }) => mediumName(medium) : undefined}
          heading="Original"
          columnLabel="Variant tag"
          columns={tags.map((tag) => ({
            id: tag,
            label: tag,
            mono: true,
            onRemove: () => setDraft((d) => ({ ...d, tags: d.tags.filter((t) => t !== tag) })),
          }))}
          field={({ track }, tag) => (
            <TextField
              value={cells[track.id]?.[tag] ?? ""}
              onValueChange={(value) =>
                setDraft((d) => ({ ...d, cells: { ...d.cells, [track.id]: { ...d.cells[track.id], [tag]: value } } }))
              }
            />
          )}
          add={
            <SearchMenu
              label="Add a tag column"
              placeholder="Type a tag…"
              trigger={<Button icon={Plus}>Add a tag</Button>}
              groups={tagGroups}
              query={typed}
              onQueryChange={setTyped}
              empty={noTag}
            />
          }
        />
      </ClashField>
    </CardForm>
  );
}
