// When two names are the same name (#1017): ignoring case, accents on Latin
// letters, full-width forms and spacing, as the server's search compares
// them (`search_fold`). It says so before a User enters twice what's here.

import type { Artist, ReleaseSummary, TextWritable } from "@/client";

/** A name as it is compared with others. */
export function foldName(name: string): string {
  return name
    .normalize("NFKD")
    // Only on Latin letters: か and が aren't the same.
    .replace(/(\p{Script=Latin})\p{Mn}+/gu, "$1")
    .normalize("NFKC")
    .toLowerCase()
    .replace(/\s+/g, " ")
    .trim();
}

/** What the lists' search takes of `text`: at most 200 characters. */
export const searchFor = (text: string) => [...text].slice(0, 200).join("");

/** A Text's forms, its Original first, without blank ones and each once. */
export function textForms(text: TextWritable): string[] {
  const forms = new Map<string, string>();
  for (const form of [text.original, ...text.variants.map((v) => v.value)]) {
    const folded = foldName(form);
    if (folded && !forms.has(folded)) forms.set(folded, form.trim());
  }
  return [...forms.values()];
}

/** Whether one of `names` is the same name as one of `forms`. */
function anySame(names: string[], forms: string[]): boolean {
  const folded = new Set(forms.map(foldName));
  return names.some((name) => folded.has(foldName(name)));
}

/** Whether an Artist goes by one of `forms`, in any form of its name or its sort name. */
export function artistGoesBy(artist: Artist, forms: string[]): boolean {
  return anySame([...textForms(artist.name), artist.sort_name], forms);
}

/** Whether a Release's title is one of `forms`, in any form of it. */
export function releaseGoesBy(release: ReleaseSummary, forms: string[]): boolean {
  return anySame(textForms(release.title), forms);
}
