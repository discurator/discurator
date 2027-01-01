// The Location picker: the Kit's combobox over the Location tree. Search
// finds a Location anywhere by name or path, a new Location can be made on
// the spot, and "No Location" clears it. Adding a Copy and the Copy Sheet
// use it, and so do a Collection's Discogs tabs.

import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Combobox, type ComboboxGroup, type ComboboxOption, toast } from "kumimono";
import { MapPin, Plus } from "lucide-react";
import { useState } from "react";

import type { Location } from "@/client";
import { createLocationMutation, listLocationsQueryKey } from "@/client/@tanstack/react-query.gen";
import { pathText, useLocations } from "@/lib/catalogue";
import { errorMessage } from "@/lib/format";

/** The Locations as a picker's options, each under the one it's in. */
export function locationOptions(list: Location[], disabled?: (location: Location) => boolean): ComboboxOption[] {
  return list.map((location) => ({
    value: String(location.id),
    label: location.name,
    icon: MapPin,
    depth: location.path.length - 1,
    // As one, so what's typed can be a path too: "Hall › Shelf".
    keywords: [pathText(location)],
    disabled: disabled?.(location),
  }));
}

export function LocationPicker({
  value,
  onChange,
  disabled,
  readOnly,
}: {
  value: number | null;
  onChange: (id: number | null) => void;
  disabled?: boolean;
  readOnly?: boolean;
}) {
  const locations = useLocations();
  const list = locations.data ?? [];
  const [query, setQuery] = useState("");
  const create = useCreateLocation(onChange);

  // Where a new Location can go: beside the chosen one, or at the top.
  const name = query.trim();
  const chosen = value == null ? undefined : locations.byId.get(value);
  const sibling = chosen?.parent_id == null ? undefined : locations.byId.get(chosen.parent_id);
  const taken = (parent: Location | undefined) =>
    list.some((l) => (l.parent_id ?? null) === (parent?.id ?? null) && normalise(l.name) === normalise(name));
  const place = (parent: Location | undefined): ComboboxOption => ({
    value: `new-${parent?.id ?? "top"}`,
    label: `New Location “${name}” ${parent ? `in ${pathText(parent)}` : "at the top"}`,
    icon: Plus,
    disabled: create.isPending || taken(parent),
    onSelect: () => create.mutate({ body: { name, parent_id: parent?.id ?? null } }),
  });
  const groups: ComboboxGroup[] = [{ options: locationOptions(list) }];
  if (name) groups.push({ fixed: true, options: [...(sibling ? [place(sibling)] : []), place(undefined)] });

  return (
    <Combobox
      label="Location"
      icon={MapPin}
      value={value == null ? undefined : String(value)}
      onValueChange={(next) => onChange(next === undefined ? null : Number(next))}
      groups={groups}
      valueLabel={chosen ? pathText(chosen) : "A Location"}
      placeholder="No Location"
      searchPlaceholder="Find a Location"
      clear="No Location"
      query={query}
      onQueryChange={setQuery}
      loading={locations.isPending}
      error={locations.isError ? "Couldn't load the Locations." : undefined}
      onRetry={() => void locations.refetch()}
      empty={list.length === 0 ? "There are no Locations yet." : "No Location matches."}
      disabled={disabled}
      readOnly={readOnly}
    />
  );
}

function useCreateLocation(onCreated: (id: number) => void) {
  const queryClient = useQueryClient();
  return useMutation({
    ...createLocationMutation(),
    onSuccess: async (location) => {
      await queryClient.invalidateQueries({ queryKey: listLocationsQueryKey() });
      toast(`Location ${pathText(location)} made`);
      onCreated(location.id);
    },
    onError: (error) => toast.danger("The Location wasn't made", { description: errorMessage(error) }),
  });
}

function normalise(text: string): string {
  return text.normalize("NFKC").toLowerCase().trim();
}
