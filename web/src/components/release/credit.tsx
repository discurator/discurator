// The Artist credit section, and the credit editor it shares with Tracks:
// one row per credited Artist (picked from the Artists, or made on the
// spot), the name it is credited as, and what joins it to the next.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import {
  ClashField,
  Combobox,
  type ComboboxGroup,
  Disclosure,
  EditCard,
  FieldRows,
  Stack,
  Text,
  TextField,
  TextLink,
  toast,
} from "kumimono";
import { MicVocal, UserPlus } from "lucide-react";
import { Fragment, useState } from "react";

import type { Artist, ArtistCredit, ArtistCreditInputWritable, Release, TextWritable } from "@/client";
import { previewArtistCredit } from "@/client";
import { createArtistMutation, listArtistsOptions, listArtistsQueryKey } from "@/client/@tanstack/react-query.gen";
import { CardForm, type ConflictField, moved, useCardEdit } from "@/components/release/editing";
import { textInput } from "@/components/release/input";
import { cleanText, textProblem, VariantField } from "@/components/release/variant-field";
import { useDebounced } from "@/lib/debounced";
import { errorMessage } from "@/lib/format";
import { tooLong } from "@/lib/limits";
import { artistGoesBy } from "@/lib/same-name";

export function CreditSection({ release }: { release: Release }) {
  return (
    <EditCard icon={MicVocal} title="Artist credit" editor={(close) => <CreditSectionEditor release={release} done={close} />}>
      <CreditView credit={release.artist_credit} />
    </EditCard>
  );
}

/** Each credited Artist, as credited; then how the credit reads. */
function CreditView({ credit }: { credit: ArtistCredit }) {
  return (
    <Stack gap="related">
      {credit.entries.map((entry, i) => (
        <Stack key={i} gap="title">
          <Text>
            <TextLink link={<Link to="/artists/$id" params={{ id: entry.artist.id }} />}>
              {entry.artist.name.display.value}
            </TextLink>
          </Text>
          {(entry.artist.name.display.tag || entry.credited_name) && (
            <Text size="small" muted>
              {[
                entry.artist.name.display.tag && entry.artist.name.original,
                entry.credited_name && `credited as ${entry.credited_name.original}`,
              ]
                .filter(Boolean)
                .join(" · ")}
            </Text>
          )}
        </Stack>
      ))}
      <Text size="small" muted>
        Reads as: {credit.original}
        {credit.display !== credit.original && ` · Shown to you as: ${credit.display}`}
      </Text>
    </Stack>
  );
}

/** An Artist credit on one line, each credited Artist a link to its page. */
export function CreditLine({ credit }: { credit: ArtistCredit }) {
  return credit.entries.map((entry, i) => (
    <Fragment key={i}>
      <TextLink plain link={<Link to="/artists/$id" params={{ id: entry.artist.id }} />}>
        {(entry.credited_name ?? entry.artist.name).display.value}
      </TextLink>
      {entry.join_phrase}
    </Fragment>
  ));
}

/** A credit being edited: the picked Artists themselves, for their names. */
export type CreditDraft = {
  entries: CreditEntry[];
};

type CreditEntry = { key: string; artist: Artist | null; credited_name: TextWritable | null; join_phrase: string };

let nextKey = 0;
const newEntry = (): CreditEntry => ({ key: String(nextKey++), artist: null, credited_name: null, join_phrase: "" });

export function creditDraft(credit: ArtistCredit): CreditDraft {
  return {
    entries: credit.entries.map((e) => ({
      ...newEntry(),
      artist: e.artist,
      credited_name: e.credited_name ? textInput(e.credited_name) : null,
      join_phrase: e.join_phrase,
    })),
  };
}

export const emptyCredit = (): CreditDraft => ({ entries: [newEntry()] });

/** What's wrong with a credit, when its fields don't say. */
export function creditProblem(draft: CreditDraft): string | undefined {
  return draft.entries.length === 0 ? "Credit at least one Artist." : undefined;
}

/** The draft as the API takes it, or what is still missing. */
export function creditInputOf(draft: CreditDraft): ArtistCreditInputWritable | string {
  const none = creditProblem(draft);
  if (none) return none;
  const entries = [];
  for (const entry of draft.entries) {
    if (!entry.artist) return "Pick an Artist for each row of the credit, or remove the row.";
    const long = tooLong(entry.join_phrase, "join_phrase");
    if (long) return long;
    const credited = entry.credited_name;
    if (credited && credited.original.trim()) {
      const problem = textProblem(credited, "The credited name");
      if (problem) return problem;
    }
    entries.push({
      artist_id: entry.artist.id,
      credited_name: credited && credited.original.trim() ? cleanText(credited) : null,
      join_phrase: entry.join_phrase,
    });
  }
  return { entries };
}

export function sameCredit(a: CreditDraft, b: CreditDraft): boolean {
  return JSON.stringify(creditKey(a)) === JSON.stringify(creditKey(b));
}

/** A credit as "Theirs: …" shows it: each name as credited, with its join phrase. */
export function showCredit(draft: CreditDraft | null): string {
  if (!draft) return "";
  return draft.entries
    .map((e) => (e.credited_name?.original || e.artist?.name.display.value || "an Artist") + e.join_phrase)
    .join("");
}

export function creditKey(draft: CreditDraft) {
  return draft.entries.map((e) => [e.artist?.id ?? null, e.credited_name, e.join_phrase]);
}

const creditFields: ConflictField<CreditDraft>[] = [
  { key: "credit", label: "Artist credit", get: creditKey, put: (_, from) => from, show: showCredit },
];

function CreditSectionEditor({ release, done }: { release: Release; done: () => void }) {
  const edit = useCardEdit(
    release,
    (r) => creditDraft(r.artist_credit),
    () => creditFields,
  );
  const { draft, setDraft, start } = edit;
  const [problem, setProblem] = useState<string>();
  return (
    <CardForm
      title="Artist credit"
      edit={edit}
      dirty={!sameCredit(draft, start)}
      problem={problem}
      onSave={() => {
        const input = creditInputOf(draft);
        setProblem(typeof input === "string" ? input : undefined);
        if (typeof input === "string") return;
        edit.save((body) => ({ ...body, artist_credit: input }), "Artist credit saved", done);
      }}
    >
      <ClashField label="Artist credit" clash={edit.clash("credit")}>
        <CreditEditor value={draft} onChange={setDraft} />
      </ClashField>
    </CardForm>
  );
}

const joinSuggestions = [" & ", ", ", " feat. ", " and ", " with ", " x ", " / "];

export function CreditEditor({ value, onChange }: { value: CreditDraft; onChange: (draft: CreditDraft) => void }) {
  const set = (i: number, change: Partial<CreditEntry>) =>
    onChange({ entries: value.entries.map((e, j) => (j === i ? { ...e, ...change } : e)) });
  const last = value.entries.length - 1;
  // A credited name is a Text too, with Variants of its own.
  const credited = value.entries.flatMap((entry, i) =>
    entry.credited_name ? [{ entry, i, text: entry.credited_name }] : [],
  );
  return (
    <Stack gap="related">
      <FieldRows
        label="Artists"
        item="Artist"
        rows={value.entries}
        rowKey={(entry) => entry.key}
        columns={[
          {
            label: "Artist",
            share: 3,
            error: (entry) => (entry.artist ? undefined : "Pick an Artist, or remove the row."),
            field: (entry, i) => <ArtistPicker value={entry.artist} onChange={(artist) => set(i, { artist })} />,
          },
          {
            label: "Credited as",
            share: 3,
            field: (entry, i) => (
              <TextField
                placeholder={entry.artist?.name.original}
                value={entry.credited_name?.original ?? ""}
                onValueChange={(original) => {
                  const variants = entry.credited_name?.variants ?? [];
                  set(i, { credited_name: original || variants.length ? { original, variants } : null });
                }}
              />
            ),
          },
          {
            label: "Joined by",
            share: 2,
            error: (entry) => tooLong(entry.join_phrase, "join_phrase"),
            field: (entry, i) => (
              <TextField
                mono
                placeholder={i < last ? " & " : undefined}
                disabled={i === last && !entry.join_phrase}
                suggestions={joinSuggestions}
                value={entry.join_phrase}
                onValueChange={(join_phrase) => set(i, { join_phrase })}
              />
            ),
          },
        ]}
        onAdd={() => {
          const entries = value.entries.map((e, j) => (j === last && !e.join_phrase ? { ...e, join_phrase: " & " } : e));
          onChange({ entries: [...entries, newEntry()] });
        }}
        onRemove={(index) => onChange({ entries: value.entries.filter((_, j) => j !== index) })}
        onMove={(from, to) => onChange({ entries: moved(value.entries, from, to) })}
      />
      {last > 0 && (
        <Text size="small" muted>
          What joins two Artists is kept as written, spaces included.
        </Text>
      )}
      <CreditPreview draft={value} />
      {credited.length > 0 && (
        <Disclosure
          label="Variants of the credited names"
          defaultOpen={credited.some(({ text }) => text.variants.length > 0)}
        >
          <Stack>
            {credited.map(({ entry, i, text }) => (
              <VariantField
                key={entry.key}
                checked
                required={false}
                label={`Artist ${i + 1}, credited as`}
                value={text}
                onChange={(credited_name) => set(i, { credited_name })}
              />
            ))}
          </Stack>
        </Disclosure>
      )}
    </Stack>
  );
}

/** How the draft reads, and how this User is shown it, from the server. */
function CreditPreview({ draft }: { draft: CreditDraft }) {
  const input = creditInputOf(draft);
  const body = typeof input === "string" ? undefined : input;
  const debounced = useDebounced(body, 300);
  // A POST that changes nothing, so it can be cached like a query.
  const preview = useQuery({
    queryKey: ["previewArtistCredit", debounced],
    queryFn: async ({ signal }) => (await previewArtistCredit({ body: debounced!, signal, throwOnError: true })).data,
    enabled: debounced !== undefined,
    placeholderData: (previous) => previous,
  });
  if (!body || !preview.data) return null;
  return (
    <Text size="small" muted>
      Reads as: {preview.data.original}
      {preview.data.display !== preview.data.original && ` · Shown to you as: ${preview.data.display}`}
    </Text>
  );
}

/**
 * Search the Artists by any form of their name, or make a new one. Those
 * that go by exactly what's typed come first, under a heading of their own,
 * so nobody is added twice (#1017).
 */
export function ArtistPicker({
  value,
  onChange,
  exclude,
  canCreate = true,
  label,
}: {
  value: Artist | null;
  onChange: (artist: Artist) => void;
  /** An Artist not to offer, such as the one being merged. */
  exclude?: number;
  /** Whether it offers to add an Artist by the name typed. */
  canCreate?: boolean;
  /** The field's accessible name, when no label names it. */
  label?: string;
}) {
  const [open, setOpen] = useState(false);
  const [search, setSearch] = useState("");
  const q = useDebounced(search.trim(), 200);
  const queryClient = useQueryClient();
  const artists = useQuery({
    ...listArtistsOptions({ query: { q: q || undefined, limit: 20 } }),
    enabled: open,
    placeholderData: (previous) => previous,
  });
  const create = useMutation({
    ...createArtistMutation(),
    onSuccess: (artist) => {
      void queryClient.invalidateQueries({ queryKey: listArtistsQueryKey() });
      onChange(artist);
    },
    onError: (error) => toast.danger(errorMessage(error)),
  });
  const found = (artists.data?.artists ?? []).filter((artist) => artist.id !== exclude);
  const typed = search.trim();
  const option = (artist: Artist) => ({
    value: String(artist.id),
    label: artist.name.display.value,
    detail: [
      artist.name.display.value !== artist.name.original && artist.name.original,
      artist.musicbrainz_id && "MusicBrainz",
      artist.discogs_id != null && "Discogs",
    ]
      .filter(Boolean)
      .join(" · "),
  });
  const same = typed ? found.filter((artist) => artistGoesBy(artist, [typed])) : [];
  const others = found.filter((artist) => !same.includes(artist));
  const groups: ComboboxGroup[] = [];
  if (same.length > 0) groups.push({ heading: "Goes by this name", options: same.map(option) });
  if (others.length > 0 || same.length === 0) groups.push({ options: others.map(option) });
  if (typed && canCreate) {
    groups.push({
      fixed: true,
      options: [
        {
          value: "create",
          label: `Add Artist “${typed}”`,
          icon: UserPlus,
          disabled: create.isPending,
          onSelect: () => create.mutate({ body: { name: { original: typed, variants: [] } } }),
        },
      ],
    });
  }
  return (
    <Combobox
      label={label}
      placeholder="Pick an Artist"
      searchPlaceholder="Search Artists…"
      empty="No Artist goes by that name."
      value={value ? String(value.id) : undefined}
      valueLabel={value?.name.display.value}
      onValueChange={(id) => {
        const artist = found.find((one) => String(one.id) === id);
        if (artist) onChange(artist);
      }}
      groups={groups}
      narrow={false}
      query={search}
      onQueryChange={setSearch}
      open={open}
      onOpenChange={setOpen}
      loading={artists.isPending && open}
      error={artists.isError ? errorMessage(artists.error) : undefined}
      onRetry={() => void artists.refetch()}
    />
  );
}
