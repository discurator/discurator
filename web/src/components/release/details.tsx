// The Details section (title, dates, country, type and release status, every
// Labels entry, barcode, Genres, Packaging and what it comes with, #873) and
// the Notes section.

import {
  Badge,
  CheckboxGroup,
  ClashField,
  Code,
  Combobox,
  EditCard,
  EmptyValue,
  Fact as KitFact,
  Facts,
  Field,
  FieldPair,
  FieldRows,
  LongText,
  Row,
  Select,
  ShowAllButton,
  Stack,
  Tag,
  TagField,
  Text,
  TextArea,
  TextField,
} from "kumimono";
import { Info, StickyNote } from "lucide-react";
import { type ReactNode, useState } from "react";

import type { Packaging, Release, ReleasePart, ReleaseStatus, ReleaseType, TextWritable } from "@/client";
import { countries, countryName } from "@/components/release/countries";
import { CardForm, type ConflictField, moved, showText, useCardEdit } from "@/components/release/editing";
import { blankToNull, isPartialDate, sameText, textInput } from "@/components/release/input";
import { cleanText, VariantField } from "@/components/release/variant-field";
import { formatsLine } from "@/lib/formats";
import { packagingNames, partNames, partsLine, statusNames } from "@/lib/packaging";
import { releaseTypeNames, releaseTypes } from "@/lib/release-types";

export function DetailsSection({
  release,
  editComesWith = false,
}: {
  release: Release;
  /** Edited from the start, at what it comes with: a Copy's Sheet links to it. */
  editComesWith?: boolean;
}) {
  const [allLabels, setAllLabels] = useState(false);
  const labels = release.labels;
  const limit = labels.length > LABELS_SHOWN ? LABELS_CUT : labels.length;
  const unfilled = !release.original_date && !release.status && !release.packaging;
  const linked = !!release.musicbrainz_id || release.discogs_id != null;
  return (
    <EditCard
      icon={Info}
      title="Details"
      editor={(close) => <DetailsEditor release={release} done={close} atComesWith={editComesWith} />}
      startsOpen={editComesWith}
    >
      <Facts layout="above">
        <Fact label="Title" wide>
          <Stack gap="title">
            <Text>{release.title.display.value}</Text>
            {release.title.display.tag && (
              <Text size="small" muted>
                {release.title.original} · Original
              </Text>
            )}
            {release.title.variants.length > 0 && <VariantList text={release.title} />}
          </Stack>
        </Fact>
        <Fact label="Date" mono>
          {release.date}
        </Fact>
        <Fact label="Original date" mono none="None">
          {release.original_date}
        </Fact>
        <Fact label="Country">{countryName(release.country)}</Fact>
        <Fact label="Type · Release status">
          {release.release_type || release.status
            ? `${release.release_type ? releaseTypeNames[release.release_type] : "Unknown"} · ${
                release.status ? statusNames[release.status] : "None"
              }`
            : null}
        </Fact>
        <Fact label={labels.length > 1 ? `Labels · ${labels.length}` : "Label · Catalogue number"} wide>
          {labels.length > 0 && (
            <Stack gap="title">
              {labels.slice(0, allLabels ? undefined : limit).map((entry, i) => (
                <Row key={i} align="baseline">
                  {entry.label ? <Text>{entry.label}</Text> : <EmptyValue>No Label</EmptyValue>}
                  {i === 0 && labels.length > 1 && <Badge>Main</Badge>}
                  {entry.catalogue_number && (
                    <Text mono muted>
                      {entry.catalogue_number}
                    </Text>
                  )}
                </Row>
              ))}
              <ShowAllButton total={labels.length} limit={limit} open={allLabels} onOpenChange={setAllLabels} />
            </Stack>
          )}
        </Fact>
        <Fact label="Barcode" mono>
          {release.barcode}
        </Fact>
        <Fact label="Formats">{release.media.length ? formatsLine(release.media) : null}</Fact>
        <Fact label="Genres" wide>
          {release.genres.length > 0 && (
            <Row gap="title">
              {release.genres.map((genre) => (
                <Tag key={genre}>{genre}</Tag>
              ))}
            </Row>
          )}
        </Fact>
        <Fact label="Packaging" none="Not set">
          {release.packaging ? packagingNames[release.packaging] : null}
        </Fact>
        <Fact label="Comes with" none="Nothing">
          {partsLine(release.comes_with)}
        </Fact>
      </Facts>
      {unfilled && linked && (
        <Text size="small" muted>
          MusicBrainz and Discogs may have the Original date, Release status and Packaging: pull them in.
        </Text>
      )}
    </EditCard>
  );
}

/** A box set with more Labels than this shows the first few, then "Show all". */
const LABELS_SHOWN = 6;
const LABELS_CUT = 4;

/** Every Variant of a Text, tag and value, for the read-only views. */
export function VariantList({ text }: { text: { variants: { tag: string; value: string }[] } }) {
  return (
    <Stack gap="title">
      {text.variants.map((v) => (
        <Text key={v.tag} size="small" muted>
          <Code>{v.tag}</Code> {v.value}
        </Text>
      ))}
    </Stack>
  );
}

/** A Fact that says so when there's nothing: "—", or `none`. */
function Fact({
  label,
  mono,
  none,
  wide,
  children,
}: {
  label: string;
  mono?: boolean;
  /** What an empty one reads: "None", "Not set". */
  none?: string;
  wide?: boolean;
  children: ReactNode;
}) {
  const empty = children === null || children === undefined || children === "" || children === false;
  return (
    <KitFact label={label} mono={mono && !empty} wide={wide}>
      {empty ? <EmptyValue>{none}</EmptyValue> : children}
    </KitFact>
  );
}

/** A Labels entry as the form edits it: either side may be blank. */
type LabelDraft = { key: string; label: string; catalogue_number: string };

let nextKey = 0;
const newLabel = (label = "", catalogue_number = ""): LabelDraft => ({ key: String(nextKey++), label, catalogue_number });

type DetailsDraft = {
  title: TextWritable;
  date: string;
  original_date: string;
  country: string;
  /** Blank is unknown. */
  release_type: ReleaseType | "";
  /** Every entry, the main one first. */
  labels: LabelDraft[];
  barcode: string;
  /** Blank is not known. */
  status: ReleaseStatus | "";
  genres: string[];
  /** Blank is not set, apart from `none`, published without one. */
  packaging: Packaging | "";
  comes_with: ReleasePart[];
};

function detailsDraft(release: Release): DetailsDraft {
  return {
    title: textInput(release.title),
    date: release.date ?? "",
    original_date: release.original_date ?? "",
    country: release.country ?? "",
    release_type: release.release_type ?? "",
    labels: release.labels.map((entry) => newLabel(entry.label ?? "", entry.catalogue_number ?? "")),
    barcode: release.barcode ?? "",
    status: release.status ?? "",
    genres: [...release.genres],
    packaging: release.packaging ?? "",
    comes_with: [...release.comes_with],
  };
}

/** The entries worth saving: a blank row is none. */
function cleanLabels(labels: LabelDraft[]): { label: string | null; catalogue_number: string | null }[] {
  return labels
    .map((entry) => ({ label: blankToNull(entry.label), catalogue_number: blankToNull(entry.catalogue_number) }))
    .filter((entry) => entry.label !== null || entry.catalogue_number !== null);
}

function labelsLine(labels: LabelDraft[]): string {
  const entries = cleanLabels(labels);
  if (!entries.length) return "None";
  return entries.map((e) => [e.label, e.catalogue_number].filter(Boolean).join(" ")).join("; ");
}

/** The Details fields, each asked about on its own after a refused save. */
const detailsFields: ConflictField<DetailsDraft>[] = (
  [
    ["title", "Title", false],
    ["date", "Date", true],
    ["original_date", "Original date", true],
    ["country", "Country", false],
    ["release_type", "Type", false],
    ["labels", "Labels", false],
    ["barcode", "Barcode", true],
    ["status", "Release status", false],
    ["genres", "Genres", false],
    ["packaging", "Packaging", false],
    ["comes_with", "Comes with", false],
  ] as const
).map(([key, label, mono]) => ({
  key,
  label,
  mono,
  get: (d) => (key === "labels" ? cleanLabels(d.labels) : d[key]),
  put: (d, from) => ({ ...d, [key]: from[key] }),
  show: (d) => {
    switch (key) {
      case "title":
        return showText(d.title);
      case "country":
        return countryName(d.country) ?? d.country;
      case "release_type":
        return d.release_type ? releaseTypeNames[d.release_type] : "Unknown";
      case "labels":
        return labelsLine(d.labels);
      case "status":
        return d.status ? statusNames[d.status] : "None";
      case "genres":
        return d.genres.join(", ") || "None";
      case "packaging":
        return d.packaging ? packagingNames[d.packaging] : "Not set";
      case "comes_with":
        return partsLine(d.comes_with) || "Nothing";
      default:
        return d[key];
    }
  },
}));

/** Packaging's choices, in MusicBrainz's order, with what some are also called. */
const packagingHints: Partial<Record<Packaging, string>> = {
  cardboard_sleeve: "paper sleeve, mini-LP",
  none: "published without one",
};

function DetailsEditor({ release, done, atComesWith }: { release: Release; done: () => void; atComesWith: boolean }) {
  const edit = useCardEdit(release, detailsDraft, () => detailsFields);
  const { draft, setDraft, start, clash } = edit;
  const set = <K extends keyof DetailsDraft>(key: K, value: DetailsDraft[K]) =>
    setDraft((d) => ({ ...d, [key]: value }));
  const setLabel = (index: number, change: Partial<LabelDraft>) =>
    set(
      "labels",
      draft.labels.map((entry, i) => (i === index ? { ...entry, ...change } : entry)),
    );

  const dirty =
    !sameText(draft.title, start.title) ||
    detailsFields.some(
      (field) => field.key !== "title" && JSON.stringify(field.get(draft)) !== JSON.stringify(field.get(start)),
    );
  const dateProblem = (value: string, what: string) =>
    value.trim() && !isPartialDate(value.trim()) ? `Write the ${what} as YYYY, YYYY-MM or YYYY-MM-DD.` : undefined;

  const save = () =>
    edit.save(
      (input) => {
        // The lists, not the deprecated single fields they would mirror.
        const { label: _label, catalogue_number: _number, genre: _genre, ...rest } = input;
        return {
          ...rest,
          title: cleanText(draft.title),
          date: blankToNull(draft.date),
          original_date: blankToNull(draft.original_date),
          country: blankToNull(draft.country),
          release_type: draft.release_type || null,
          labels: cleanLabels(draft.labels),
          barcode: blankToNull(draft.barcode),
          status: draft.status || null,
          genres: draft.genres,
          packaging: draft.packaging || null,
          comes_with: draft.comes_with,
        };
      },
      "Details saved",
      done,
    );

  return (
    <CardForm title="Details" edit={edit} dirty={dirty} onSave={save}>
      <ClashField label="Title" clash={clash("title")}>
        <VariantField checked label="Title" value={draft.title} onChange={(t) => set("title", t)} saved={release.title} />
      </ClashField>
      <FieldPair>
        <ClashField label="Date" clash={clash("date")}>
          <Field label="Date" hint="YYYY-MM-DD, or just YYYY" error={dateProblem(draft.date, "date")}>
            <TextField
              mono
              inputMode="numeric"
              placeholder="1998-04-22"
              value={draft.date}
              onValueChange={(v) => set("date", v)}
            />
          </Field>
        </ClashField>
        <ClashField label="Original date" clash={clash("original_date")}>
          <Field
            label="Original date"
            hint="When it was first released, in any edition"
            error={dateProblem(draft.original_date, "Original date")}
          >
            <TextField
              mono
              inputMode="numeric"
              value={draft.original_date}
              onValueChange={(v) => set("original_date", v)}
            />
          </Field>
        </ClashField>
      </FieldPair>
      <FieldPair>
        <ClashField label="Country" clash={clash("country")}>
          <Field label="Country">
            <CountryPicker value={draft.country} onChange={(c) => set("country", c)} />
          </Field>
        </ClashField>
        <ClashField label="Type" clash={clash("release_type")}>
          <Field label="Type">
            <Select
              placeholder="Unknown"
              value={draft.release_type || undefined}
              onValueChange={(v) => set("release_type", (v as ReleaseType | undefined) ?? "")}
              options={releaseTypes.map((t) => ({ value: t, label: releaseTypeNames[t] }))}
            />
          </Field>
        </ClashField>
      </FieldPair>
      <ClashField label="Labels" clash={clash("labels")}>
        <Stack gap="related">
          <FieldRows
            label="Labels"
            item="Label"
            first="Main"
            rows={draft.labels}
            rowKey={(entry) => entry.key}
            columns={[
              {
                label: "Label",
                share: 6,
                field: (entry, i) => (
                  <TextField value={entry.label} onValueChange={(label) => setLabel(i, { label })} />
                ),
              },
              {
                label: "Catalogue number",
                share: 5,
                field: (entry, i) => (
                  <TextField
                    mono
                    value={entry.catalogue_number}
                    onValueChange={(catalogue_number) => setLabel(i, { catalogue_number })}
                  />
                ),
              },
            ]}
            onAdd={() => set("labels", [...draft.labels, newLabel()])}
            onRemove={(index) =>
              set(
                "labels",
                draft.labels.filter((_, i) => i !== index),
              )
            }
            onMove={(from, to) => set("labels", moved(draft.labels, from, to))}
          />
          <Text size="small" muted>
            The first is the Main label: it fills {"{label}"} in naming patterns. Either half of an entry may be empty.
          </Text>
        </Stack>
      </ClashField>
      <FieldPair>
        <ClashField label="Barcode" clash={clash("barcode")}>
          <Field label="Barcode">
            <TextField mono inputMode="numeric" value={draft.barcode} onValueChange={(v) => set("barcode", v)} />
          </Field>
        </ClashField>
        <ClashField label="Release status" clash={clash("status")}>
          <Field label="Release status">
            <Select
              placeholder="Not set"
              value={draft.status || undefined}
              onValueChange={(v) => set("status", (v as ReleaseStatus | undefined) ?? "")}
              options={(Object.keys(statusNames) as ReleaseStatus[]).map((status) => ({
                value: status,
                label: statusNames[status],
              }))}
            />
          </Field>
        </ClashField>
      </FieldPair>
      <ClashField label="Genres" clash={clash("genres")}>
        <Field
          label="Genres"
          hint="In order, the main one first. Any genre or style, as the sources write them."
        >
          <TagField placeholder="Add a Genre" value={draft.genres} onValueChange={(genres) => set("genres", genres)} />
        </Field>
      </ClashField>
      <FieldPair>
        <ClashField label="Packaging" clash={clash("packaging")}>
          <Field label="Packaging" hint="How the edition was published, in MusicBrainz's terms">
            <Select
              placeholder="Not set"
              value={draft.packaging || undefined}
              onValueChange={(v) => set("packaging", (v as Packaging | undefined) ?? "")}
              options={(Object.keys(packagingNames) as Packaging[]).map((packaging) => ({
                value: packaging,
                label: packagingNames[packaging],
                detail: packagingHints[packaging],
              }))}
            />
          </Field>
        </ClashField>
        <ClashField label="Comes with" clash={clash("comes_with")}>
          <CheckboxGroup
            inline
            startsHere={atComesWith}
            label="Comes with"
            hint="What the edition came with. Whether a Copy still has it is the Copy's."
            options={(Object.keys(partNames) as ReleasePart[]).map((part) => ({ value: part, label: partNames[part] }))}
            value={draft.comes_with}
            onValueChange={(parts) =>
              // In the parts' own order, whichever was picked first.
              set(
                "comes_with",
                (Object.keys(partNames) as ReleasePart[]).filter((part) => parts.includes(part)),
              )
            }
          />
        </ClashField>
      </FieldPair>
    </CardForm>
  );
}

/** A country, from its name or its code. */
export function CountryPicker({ value, onChange }: { value: string; onChange: (code: string) => void }) {
  return (
    <Combobox
      label="Country"
      placeholder="None"
      clear="None"
      searchPlaceholder="Search countries…"
      empty="No such country."
      value={value ? value.toUpperCase() : undefined}
      valueLabel={countryName(value) ?? value}
      onValueChange={(code) => onChange(code ?? "")}
      groups={[{ options: countries.map((c) => ({ value: c.code, label: c.name, detail: c.code, keywords: [c.code] })) }]}
    />
  );
}

export function NotesSection({ release }: { release: Release }) {
  return (
    <EditCard icon={StickyNote} title="Notes" editor={(close) => <NotesEditor release={release} done={close} />}>
      {release.notes ? <LongText>{release.notes}</LongText> : <Text muted>No notes yet.</Text>}
    </EditCard>
  );
}

const notesFields: ConflictField<string>[] = [
  { key: "notes", label: "Notes", get: (d) => d, put: (_, from) => from, show: (d) => d },
];

function NotesEditor({ release, done }: { release: Release; done: () => void }) {
  const edit = useCardEdit(
    release,
    (r) => r.notes ?? "",
    () => notesFields,
  );
  const { draft: notes, setDraft: setNotes, start } = edit;
  return (
    <CardForm
      title="Notes"
      edit={edit}
      dirty={notes !== start}
      onSave={() => edit.save((input) => ({ ...input, notes: blankToNull(notes) }), "Notes saved", done)}
    >
      <ClashField label="Notes" clash={edit.clash("notes")}>
        <TextArea
          label="Notes"
          value={notes}
          maxLength={10000}
          placeholder="Pressing details, what came in the box…"
          onValueChange={setNotes}
        />
      </ClashField>
    </CardForm>
  );
}
