// A Location's Copies by Collection. Locations are shared and physical, so a
// shelf can hold several Collections' Copies: the counts name each one
// there, and when the sidebar's scope hides some of them a notice says so
// and offers All Collections. Counts are totals, with the sub-Locations' (as
// the Copies listed are).

import { Button, Notice } from "kumimono";
import { Layers } from "lucide-react";

import type { Location } from "@/client";
import { useCollections } from "@/lib/catalogue";
import { formatNumber } from "@/lib/format";
import { useScope } from "@/lib/scope";

/** The Location's Collections with Copies there, the picked one first, then most Copies first. */
function useByCollection(location: Location) {
  const { scope } = useScope();
  const collections = useCollections();
  const rows = location.collections
    .filter((c) => c.total_copy_count > 0)
    .map((c) => ({ ...c, name: collections.byId.get(c.collection_id)?.name ?? "A Collection", picked: c.collection_id === scope }))
    .sort((a, b) => Number(b.picked) - Number(a.picked) || b.total_copy_count - a.total_copy_count);
  return { rows, scope, collections };
}

/** "120 in CDs", "78 in Vinyl": how many each Collection has there, where several do. */
export function useCollectionCounts(location: Location): string[] {
  const { rows } = useByCollection(location);
  return rows.length > 1 ? rows.map((row) => `${formatNumber(row.total_copy_count)} in ${row.name}`) : [];
}

/** How many of the Location's Copies the scope hides, and whose; none while every Collection shows. */
export function useHidden(location: Location) {
  const { rows, scope, collections } = useByCollection(location);
  if (scope === "all" || (collections.data?.length ?? 0) < 2) return undefined;
  const others = rows.filter((r) => !r.picked);
  const count = others.reduce((n, r) => n + r.total_copy_count, 0);
  if (count === 0) return undefined;
  return { count, others, picked: collections.byId.get(scope)?.name ?? "this Collection" };
}

/** "This Location also holds 78 Copies of Sam's Collection. Only Alex's Collection is shown." */
export function ScopeNotice({ location }: { location: Location }) {
  const hidden = useHidden(location);
  const { setScope } = useScope();
  if (!hidden) return null;
  const copies = hidden.count === 1 ? "1 Copy" : `${formatNumber(hidden.count)} Copies`;
  const whose = hidden.others.length === 1 ? hidden.others[0].name : `${hidden.others.length} other Collections`;
  return (
    <Notice icon={Layers} actions={<Button icon={Layers} onClick={() => setScope("all")}>Show all Collections</Button>}>
      This Location also holds {copies} of {whose}. Only {hidden.picked} is shown.
    </Notice>
  );
}
