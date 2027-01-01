// The Location tree on the Locations page: every Location under the one
// it's in, with its total Copy count, as the Kit's `Tree`. Its field filters
// them by any part of the path. Dragging one onto another moves it there; the
// Move button on the Location does the same for keyboards and phones.

import { Tree, type TreeItem } from "kumimono";

import type { Location } from "@/client";

/** The ids of a Location and of everything under it. */
export function subtreeOf(id: number, list: Location[]): Set<number> {
  const out = new Set([id]);
  // Outline order: a Location's sub-Locations follow it.
  for (const l of list) if (l.parent_id != null && out.has(l.parent_id)) out.add(l.id);
  return out;
}

/** Its parents, the top one first. */
export function ancestorsOf(location: Location, byId: Map<number, Location>): Location[] {
  const out: Location[] = [];
  let at = location.parent_id == null ? undefined : byId.get(location.parent_id);
  while (at && !out.includes(at)) {
    out.unshift(at);
    at = at.parent_id == null ? undefined : byId.get(at.parent_id);
  }
  return out;
}

/** The Locations as the Kit's tree takes them, each with its total Copies if it has any. */
export function locationItems(list: Location[]): TreeItem[] {
  const inside = new Map<number | null, Location[]>();
  for (const location of list) {
    const parent = location.parent_id ?? null;
    inside.set(parent, [...(inside.get(parent) ?? []), location]);
  }
  const itemsIn = (parent: number | null): TreeItem[] =>
    (inside.get(parent) ?? []).map((location) => ({
      id: String(location.id),
      label: location.name,
      count: location.total_copy_count || undefined,
      items: itemsIn(location.id),
    }));
  return itemsIn(null);
}

export function LocationTree({
  locations,
  selected,
  onSelect,
  onMove,
}: {
  locations: Location[];
  selected: number | undefined;
  onSelect: (id: number) => void;
  /** Move a Location under another (`null`: to the top). */
  onMove: (id: number, parentId: number | null) => void;
}) {
  return (
    <Tree
      label="Locations"
      items={locationItems(locations)}
      picked={selected === undefined ? undefined : String(selected)}
      onPickedChange={(id) => onSelect(Number(id))}
      search="Filter Locations…"
      noMatches="No Location matches."
      onMove={(id, into) => onMove(Number(id), into === null ? null : Number(into))}
    />
  );
}
