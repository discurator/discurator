// Lookups the listings share: Location paths and Collection names by id,
// from the one cached copy of each list. Live updates refetch them
// (`location_changed`, `collection_changed`).

import { useQuery } from "@tanstack/react-query";
import { useMemo } from "react";

import type { Collection, Location } from "@/client";
import { listCollectionsOptions, listLocationsOptions } from "@/client/@tanstack/react-query.gen";

/** How a Location's path reads: "Living room › Shelf 3 › Box A". */
export function pathText(location: Pick<Location, "path">): string {
  return location.path.join(" › ");
}

/** Every Location by id, in outline order (`GET /api/locations`). */
export function useLocations() {
  const query = useQuery(listLocationsOptions());
  const byId = useMemo(
    () => new Map<number, Location>((query.data ?? []).map((l) => [l.id, l])),
    [query.data],
  );
  return { ...query, byId };
}

/**
 * Whether the signed-in User may change the Collection and its Copies (#83):
 * one shared with them to view only, they may see but not change. Unknown
 * (still loading) counts as no.
 */
export function canEdit(collection: Pick<Collection, "access"> | undefined): boolean {
  return collection?.access === "edit";
}

/**
 * Every Collection the User may see, by id, and those they may change
 * (`editable`), for the pickers that put Copies in one.
 */
export function useCollections() {
  const query = useQuery(listCollectionsOptions());
  const byId = useMemo(
    () => new Map<number, Collection>((query.data ?? []).map((c) => [c.id, c])),
    [query.data],
  );
  const editable = useMemo(() => (query.data ?? []).filter(canEdit), [query.data]);
  return { ...query, byId, editable };
}
