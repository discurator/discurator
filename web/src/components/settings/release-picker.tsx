// Which Release a preview names: the one picked last in this browser, else
// the newest, with a search over every Release to pick another.

import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { Combobox } from "kumimono";
import { useDeferredValue, useState } from "react";

import type { ReleaseSummary } from "@/client";
import { getReleaseOptions, listReleasesOptions } from "@/client/@tanstack/react-query.gen";
import { useStored } from "@/lib/stored";

const isId = (value: unknown): value is number | null =>
  value === null || (typeof value === "number" && Number.isInteger(value));

/**
 * The Release to preview: `id` is `undefined` while it is being found, and
 * `null` when there are no Releases at all.
 */
export function usePreviewRelease(): {
  id: number | null | undefined;
  title: string | undefined;
  pick: (release: ReleaseSummary) => void;
} {
  const [stored, setStored] = useStored<number | null>("discurator.settings.preview-release", null, isId);
  const remembered = useQuery({
    ...getReleaseOptions({ path: { id: stored ?? 0 } }),
    enabled: stored != null,
    retry: false,
  });
  // A remembered Release that has since gone falls back to the newest.
  const usable = stored != null && !remembered.isError;
  const newest = useQuery({
    ...listReleasesOptions({ query: { sort: "created_at", order: "desc", limit: 1 } }),
    enabled: !usable,
  });
  const pick = (release: ReleaseSummary) => setStored(release.id);
  if (usable) {
    return { id: remembered.data ? stored : undefined, title: remembered.data?.title.display.value, pick };
  }
  const first = newest.data?.releases[0];
  return { id: newest.data ? (first?.id ?? null) : undefined, title: first?.title.display.value, pick };
}

export function ReleasePicker({ release }: { release: ReturnType<typeof usePreviewRelease> }) {
  const [open, setOpen] = useState(false);
  const [search, setSearch] = useState("");
  const q = useDeferredValue(search.trim());
  const releases = useQuery({
    ...listReleasesOptions({ query: { q: q || undefined, limit: 20 } }),
    enabled: open,
    placeholderData: keepPreviousData,
  });
  const found = releases.data?.releases ?? [];
  return (
    <Combobox
      label="Release to preview"
      value={release.id == null ? undefined : String(release.id)}
      valueLabel={release.title}
      onValueChange={(id) => {
        const picked = found.find((one) => String(one.id) === id);
        if (picked) release.pick(picked);
      }}
      groups={[
        {
          options: found.map((one) => ({
            value: String(one.id),
            label: one.title.display.value,
            detail: one.artist_credit.display,
          })),
        },
      ]}
      placeholder="Pick a Release"
      searchPlaceholder="Search Releases…"
      open={open}
      onOpenChange={setOpen}
      query={search}
      onQueryChange={setSearch}
      narrow={false}
      loading={releases.isPending}
      error={releases.isError ? "Couldn't search the Releases." : undefined}
      onRetry={() => void releases.refetch()}
      empty="No Release matches."
    />
  );
}
