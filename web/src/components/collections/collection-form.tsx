// A Collection's own settings: its name and default Media library, as the
// New Collection dialog and the Settings tab edit them.

import { useQuery } from "@tanstack/react-query";
import { Field, Select, TextField } from "kumimono";

import { listMediaLibrariesOptions } from "@/client/@tanstack/react-query.gen";

export type CollectionDraft = { name: string; default_media_library_id: number | null };

export function CollectionFields({
  draft,
  onChange,
}: {
  draft: CollectionDraft;
  onChange: (draft: CollectionDraft) => void;
}) {
  const libraries = useQuery(listMediaLibrariesOptions());
  const chosen = draft.default_media_library_id;
  return (
    <>
      <Field label="Name" error={draft.name.trim() ? undefined : "A Collection needs a name."}>
        <TextField
          value={draft.name}
          maxLength={200}
          placeholder="Sam's Collection"
          onValueChange={(name) => onChange({ ...draft, name })}
        />
      </Field>
      <Field label="Default Media library" hint="Where Rips of its Discs go, unless a Rip says otherwise.">
        <Select
          options={(libraries.data ?? [])
            // Nothing can be ripped into a Mirror.
            .filter((library) => !library.follows)
            .map((library) => ({ value: String(library.id), label: library.name }))}
          value={chosen == null ? undefined : String(chosen)}
          onValueChange={(id) => onChange({ ...draft, default_media_library_id: id === undefined ? null : Number(id) })}
          placeholder="None, uses the Drive's last"
        />
      </Field>
    </>
  );
}

/** The Media library's name, or how a Collection without one behaves. */
export function useLibraryName(id: number | null | undefined): string {
  const libraries = useQuery(listMediaLibrariesOptions());
  if (id == null) return "none, uses the Drive's last";
  return libraries.data?.find((l) => l.id === id)?.name ?? "…";
}
