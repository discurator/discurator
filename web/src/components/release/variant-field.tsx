// The editor for a Text (design system: VariantField): the Original, then
// one row per Variant with its BCP 47 tag, its value and a remove button,
// then "Add Variant", and a line saying which form this User sees: the saved
// Text's `display`, or, while the draft differs, what the server says the
// draft would show (`POST /api/texts/preview`), since only it resolves
// display preferences.

import { useQuery } from "@tanstack/react-query";
import { Code, Combobox, type ComboboxGroup, FieldRows, NamesField, Stack, Text as TextLine, TextField } from "kumimono";
import { type ReactNode, useEffect, useMemo, useState } from "react";

import type { DisplayForm, Text, TextWritable } from "@/client";
import { previewText } from "@/client";
import { meOptions } from "@/client/@tanstack/react-query.gen";
import { sameText, textInput } from "@/components/release/input";

/** Tags worth offering first: the usual romanisations and translations. */
const commonTags = [
  "ja-Latn",
  "en",
  "ja",
  "zh-Latn-pinyin",
  "zh-Hans",
  "zh-Hant",
  "ko-Latn",
  "ru-Latn",
  "uk-Latn",
  "el-Latn",
  "ar-Latn",
  "he-Latn",
  "th-Latn",
  "und-Latn",
];

/** The tags the User's display preferences name, then the common ones. */
export function useTagSuggestions(): string[] {
  const me = useQuery(meOptions());
  return useMemo(() => {
    const preferred = (me.data?.preferences.display_variants ?? []).filter(
      (entry) => entry !== "original" && !entry.includes("*"),
    );
    return [...new Set([...preferred, ...commonTags])];
  }, [me.data]);
}

/** The tags to pick from, and the one typed in, in a `Combobox` or a `SearchMenu`. */
export function tagChoices(suggestions: string[], typed: string, taken: string[]) {
  const own = typed.trim();
  return {
    tags: suggestions.map((tag) => ({ value: tag, label: tag, disabled: taken.includes(tag) })),
    own: own && !suggestions.includes(own) ? { value: own, label: `Use “${own}”`, disabled: taken.includes(own) } : undefined,
  };
}

export const noTag = "No suggestion. Type a tag such as ja-Latn.";

/** A BCP 47 tag: one of the suggestions, or any tag typed in. */
function TagCombobox({
  value,
  onChange,
  taken,
}: {
  value: string;
  onChange: (tag: string) => void;
  /** Tags already used, which can't be picked again. */
  taken: string[];
}) {
  const [search, setSearch] = useState("");
  const { tags, own } = tagChoices(
    useTagSuggestions(),
    search,
    taken.filter((tag) => tag !== value),
  );
  const groups: ComboboxGroup[] = [{ heading: "Suggested", options: tags }];
  if (own) groups.push({ fixed: true, options: [own] });
  return (
    <Combobox
      mono
      placeholder="Tag"
      searchPlaceholder="Type a tag…"
      value={value || undefined}
      onValueChange={(tag) => onChange(tag ?? "")}
      groups={groups}
      query={search}
      onQueryChange={setSearch}
      empty={noTag}
    />
  );
}

/**
 * `value` is the draft; `saved` is the Text as the server sent it, whose
 * `display` says which form this User is shown.
 */
export function VariantField({
  label,
  value,
  onChange,
  saved,
  required = true,
  checked = false,
}: {
  label: string;
  value: TextWritable;
  onChange: (text: TextWritable) => void;
  saved?: Text | null;
  /** An optional Text (a Medium's title) may be left blank, for none. */
  required?: boolean;
  /** Says what's wrong under the fields. Only a Kit `Form` knows when to. */
  checked?: boolean;
}) {
  const shown = useShownForm(value, saved, required);
  const tags = value.variants.map((v) => v.tag);
  const setVariant = (i: number, change: Partial<{ tag: string; value: string }>) =>
    onChange({ ...value, variants: value.variants.map((v, j) => (j === i ? { ...v, ...change } : v)) });
  const blank = !value.original.trim();
  return (
    <NamesField
      label={label}
      optional={!required}
      hint={shown}
      error={checked && required && blank ? `${label} needs its Original.` : undefined}
      item="Variant"
      rows={value.variants.map((variant, i) => ({ ...variant, key: String(i) }))}
      rowKey={(row) => row.key}
      language={(row, i) => <TagCombobox value={row.tag} onChange={(tag) => setVariant(i, { tag })} taken={tags} />}
      name={(row, i) => <TextField value={row.value} onValueChange={(v) => setVariant(i, { value: v })} />}
      rowError={checked && (required || !blank) ? (_row, i) => variantProblem(value, i) : undefined}
      onAdd={() => onChange({ ...value, variants: [...value.variants, { tag: "", value: "" }] })}
      onRemove={(i) => onChange({ ...value, variants: value.variants.filter((_, j) => j !== i) })}
    >
      <TextField value={value.original} onValueChange={(original) => onChange({ ...value, original })} />
    </NamesField>
  );
}

/** The Variants of a Text whose Original is edited elsewhere, such as a Track's title. */
export function VariantRows({
  label,
  value,
  onChange,
}: {
  label: string;
  value: TextWritable;
  onChange: (text: TextWritable) => void;
}) {
  const shown = useShownForm(value, undefined, true);
  const tags = value.variants.map((v) => v.tag);
  const setVariant = (i: number, change: Partial<{ tag: string; value: string }>) =>
    onChange({ ...value, variants: value.variants.map((v, j) => (j === i ? { ...v, ...change } : v)) });
  return (
    <Stack gap="related">
      <FieldRows
        label={label}
        item="Variant"
        rows={value.variants.map((variant, i) => ({ ...variant, key: String(i) }))}
        rowKey={(row) => row.key}
        columns={[
          {
            label: "Tag",
            share: 2,
            error: (row) => (row.tag.trim() ? undefined : "Give this Variant a tag."),
            field: (row, i) => <TagCombobox value={row.tag} onChange={(tag) => setVariant(i, { tag })} taken={tags} />,
          },
          {
            label: "Variant",
            share: 3,
            error: (row) => (row.value.trim() ? undefined : "Fill in this Variant, or remove it."),
            field: (row, i) => <TextField value={row.value} onValueChange={(v) => setVariant(i, { value: v })} />,
          },
        ]}
        onAdd={() => onChange({ ...value, variants: [...value.variants, { tag: "", value: "" }] })}
        onRemove={(i) => onChange({ ...value, variants: value.variants.filter((_, j) => j !== i) })}
      />
      {shown && (
        <TextLine size="small" muted>
          {shown}
        </TextLine>
      )}
    </Stack>
  );
}

/** What's wrong with one Variant of a draft Text. */
function variantProblem(text: TextWritable, index: number): string | undefined {
  const { tag, value } = text.variants[index];
  if (!tag.trim()) return "Give this Variant a tag.";
  if (!value.trim()) return "Fill in this Variant, or remove it.";
  if (text.variants.some((v, i) => i < index && v.tag.trim() === tag.trim())) return "Another Variant has the same tag.";
  return undefined;
}

/**
 * "You see: …" for the saved Text; "You'll see: …" once the draft would
 * show another form, as the server resolves it for the draft. Nothing for a
 * draft that isn't a whole Text yet, unless there is a saved one.
 */
function useShownForm(value: TextWritable, saved: Text | null | undefined, required: boolean): ReactNode {
  const draft = cleanText(value);
  const whole = draft.original !== "" && !textProblem(value, "It", required);
  const unchanged = !!saved && sameText(draft, textInput(saved));
  // A new Text with no Variants shows its Original: no need to ask.
  const ask = whole && !unchanged && (!!saved || draft.variants.length > 0);
  const key = useSettled(ask ? JSON.stringify(draft) : "", 300);
  // A POST that changes nothing, so it can be cached like a query.
  const preview = useQuery({
    queryKey: ["previewText", key],
    queryFn: async ({ signal }) =>
      (await previewText({ body: JSON.parse(key) as TextWritable, signal, throwOnError: true })).data,
    enabled: key !== "",
    staleTime: Infinity,
    placeholderData: (previous) => previous,
  });
  const next = ask && preview.data ? preview.data.display : undefined;
  if (next && (!saved || !sameForm(next, saved.display))) return <FormLine label="You'll see" form={next} />;
  if (saved) return <FormLine label="You see" form={saved.display} />;
  return null;
}

function sameForm(a: DisplayForm, b: DisplayForm): boolean {
  return a.value === b.value && (a.tag ?? null) === (b.tag ?? null);
}

function FormLine({ label, form }: { label: string; form: DisplayForm }) {
  return (
    <>
      {label}: {form.value}
      {form.tag && (
        <>
          {" "}
          (<Code>{form.tag}</Code>)
        </>
      )}
    </>
  );
}

/** `value` once it has stayed the same for `ms`. */
function useSettled(value: string, ms: number): string {
  const [settled, setSettled] = useState(value);
  useEffect(() => {
    const timer = setTimeout(() => setSettled(value), ms);
    return () => clearTimeout(timer);
  }, [value, ms]);
  return settled;
}

/** A draft Text's problems: a Variant without a tag, or a tag used twice. */
export function textProblem(text: TextWritable, label: string, required = true): string | undefined {
  if (required && !text.original.trim()) return `${label} needs its Original.`;
  if (text.variants.some((v) => !v.tag.trim())) return `Give each Variant of ${label.toLowerCase()} a tag.`;
  if (text.variants.some((v) => !v.value.trim())) return `Fill in each Variant of ${label.toLowerCase()}, or remove it.`;
  const tags = text.variants.map((v) => v.tag.trim());
  if (new Set(tags).size !== tags.length) return `${label} has two Variants with the same tag.`;
  return undefined;
}

/** A draft Text as the API takes it: trimmed, Variants sorted by tag. */
export function cleanText(text: TextWritable): TextWritable {
  return {
    original: text.original.trim(),
    variants: text.variants
      .map((v) => ({ tag: v.tag.trim(), value: v.value.trim() }))
      .sort((a, b) => (a.tag < b.tag ? -1 : a.tag > b.tag ? 1 : 0)),
  };
}
