// An ordered Variant preference list (`VariantPreferences`): which form of a
// name is shown, or written into paths or tags. Each entry is a language tag
// (`ja-Latn`), a range (`*-Latn`, `*`), and the Original is always the last
// resort, so it is drawn at the end rather than stored.

import { Button, OrderedRows, SearchMenu } from "kumimono";
import { Plus } from "lucide-react";
import { useState } from "react";

/** Entries worth offering first: the usual romanisations and translations. */
const suggestions = [
  "ja-Latn",
  "*-Latn",
  "en",
  "ja",
  "zh-Latn-pinyin",
  "zh-Hans",
  "zh-Hant",
  "ko-Latn",
  "ru-Latn",
  "*",
];

/** A list as the server keeps it, without the `original` that ends it. */
export function withoutOriginal(entries: string[]): string[] {
  const end = entries.findIndex((entry) => entry.toLowerCase() === "original");
  return end === -1 ? entries : entries.slice(0, end);
}

function displayName(type: "language" | "script" | "region", code: string): string | undefined {
  try {
    const name = new Intl.DisplayNames(["en"], { type, fallback: "none" }).of(code);
    return name && name !== code ? name : undefined;
  } catch {
    return undefined;
  }
}

/** "Japanese, romanised", "Any romanisation", "Chinese, Simplified Han". */
export function describeEntry(entry: string): string | undefined {
  if (entry === "*") return "Any Variant";
  const [language, ...rest] = entry.split("-");
  const script = rest.find((part) => /^[A-Za-z]{4}$/.test(part));
  const region = rest.find((part) => /^([A-Za-z]{2}|\d{3})$/.test(part));
  const others = rest.filter((part) => part !== script && part !== region);
  const scriptName =
    script && (script.toLowerCase() === "latn" ? "romanised" : displayName("script", script));
  if (language === "*") {
    if (script?.toLowerCase() === "latn") return "Any romanisation";
    return scriptName ? `Any language, ${scriptName}` : undefined;
  }
  const languageName = language === "und" ? "Any language" : displayName("language", language);
  if (!languageName) return undefined;
  const parts = [languageName, scriptName, region && displayName("region", region)].filter(Boolean);
  const detail = others.length ? ` (${others.join(", ")})` : "";
  return parts.join(", ") + detail;
}

export function VariantPreferenceList({
  label,
  value,
  onChange,
  last = "Then the Original",
  error,
}: {
  label: string;
  value: string[];
  onChange: (entries: string[]) => void;
  /** What comes after the list: always the Original. */
  last?: string;
  /** The server's word on the list, if it refused it. */
  error?: string;
}) {
  return (
    <OrderedRows
      label={label}
      rows={value}
      rowKey={(entry) => entry}
      row={(entry) => ({ title: entry, mono: true, description: describeEntry(entry) })}
      onMove={(from, to) => {
        const next = [...value];
        const [entry] = next.splice(from, 1);
        next.splice(to, 0, entry);
        onChange(next);
      }}
      onRemove={(index) => onChange(value.filter((_, i) => i !== index))}
      last={last}
      add={<AddEntry taken={value} onAdd={(entry) => onChange([...value, entry])} />}
      error={error}
      live
    />
  );
}

function AddEntry({ taken, onAdd }: { taken: string[]; onAdd: (entry: string) => void }) {
  const [query, setQuery] = useState("");
  const typed = query.trim();
  const lower = taken.map((entry) => entry.toLowerCase());
  const item = (entry: string, label = entry) => ({
    value: label,
    label,
    detail: describeEntry(entry),
    keywords: [describeEntry(entry) ?? ""],
    disabled: lower.includes(entry.toLowerCase()),
    onSelect: () => onAdd(entry),
  });
  const own = typed && !suggestions.includes(typed) && typed.toLowerCase() !== "original";
  return (
    <SearchMenu
      trigger={
        <Button size="sm" icon={Plus}>
          Add a language or script
        </Button>
      }
      label="Add a language or script"
      placeholder="A tag, such as ja-Latn"
      query={query}
      onQueryChange={setQuery}
      empty="Type a language tag such as ja-Latn, or a range such as *-Latn."
      groups={[
        ...(own ? [{ items: [item(typed, `Use ${typed}`)] }] : []),
        { heading: "Suggested", items: suggestions.map((entry) => item(entry)) },
      ]}
    />
  );
}
