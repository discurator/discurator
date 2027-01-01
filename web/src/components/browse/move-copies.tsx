// "Move to Location" for the Copies picked in the table (design: Browse ·
// table view). There is no bulk endpoint, so each Copy is fetched afresh
// and replaced with its new Location, one after another, from the revision
// just fetched (`If-Match`).

import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Button, SearchMenu, type SearchMenuGroup, toast } from "kumimono";
import { MapPin, MapPinOff, Plus } from "lucide-react";
import { useState } from "react";

import { type Copy, getCopy, replaceCopy } from "@/client";
import {
  createLocationMutation,
  getCopyQueryKey,
  listLocationsQueryKey,
} from "@/client/@tanstack/react-query.gen";
import { inputWith } from "@/components/copy/input";
import { pathText, useLocations } from "@/lib/catalogue";
import { errorMessage } from "@/lib/format";
import { ifMatch, isStale } from "@/lib/revision";
import { on } from "@/live/invalidations";
import { keepAnswer } from "@/live/stale";

/**
 * Move the Copy `id` to `locationId`, from its revision just fetched, so a
 * save made meanwhile is never undone. Refused because one landed between
 * the fetch and the save, it fetches again and retries: the move changes
 * only the Location.
 */
async function moveOne(id: number, locationId: number | null): Promise<Copy> {
  for (let attempt = 1; ; attempt++) {
    const { data: copy } = await getCopy({ path: { id }, throwOnError: true });
    try {
      const { data: saved } = await replaceCopy({
        path: { id },
        headers: ifMatch(copy.revision),
        body: inputWith(copy, { location_id: locationId }),
        throwOnError: true,
      });
      return saved;
    } catch (error) {
      if (!isStale(error) || attempt === 3) throw error;
    }
  }
}

/**
 * Moves the Copies `ids` to a Location, or out of theirs with `null`, one
 * after another, then says how it went in a toast.
 */
function useMoveCopies(ids: number[], onMoved: () => void) {
  const queryClient = useQueryClient();
  const locations = useLocations();
  return useMutation({
    mutationFn: async (locationId: number | null) => {
      let moved = 0;
      try {
        for (const id of ids) {
          const saved = await moveOne(id, locationId);
          keepAnswer(queryClient, getCopyQueryKey({ path: { id } }), saved);
          moved++;
        }
      } catch (error) {
        throw Object.assign(new Error(errorMessage(error)), { moved });
      }
      return moved;
    },
    onSettled: () => {
      for (const id of ["listCopies", "listReleaseCopies", "copySummary", "listLocations"] as const) {
        void queryClient.invalidateQueries({ queryKey: on(id) });
      }
    },
    onSuccess: (moved, locationId) => {
      const place = locationId == null ? undefined : locations.byId.get(locationId);
      toast(
        `${moved === 1 ? "Moved 1 Copy" : `Moved ${moved} Copies`} ${place ? `to ${pathText(place)}` : "out of their Locations"}`,
      );
      onMoved();
    },
    onError: (error: Error & { moved?: number }) => {
      toast.danger(
        error.moved ? `Moved ${error.moved} of ${ids.length} Copies, then stopped` : "The Copies weren't moved",
        { description: error.message },
      );
    },
  });
}

function moveLabel(count: number): string {
  return count === 1 ? "Move 1 Copy" : `Move ${count} Copies`;
}

/**
 * A button that opens the Locations to move the picked Copies to: the
 * Location tree, unfolded, narrowed by name or path; a new Location made from
 * what's typed; and "No Location", which always shows. On phones it opens as
 * a drawer.
 */
export function MoveToLocation({ ids, onMoved }: { ids: number[]; onMoved: () => void }) {
  const label = moveLabel(ids.length);
  const [query, setQuery] = useState("");
  const locations = useLocations();
  const move = useMoveCopies(ids, onMoved);
  const queryClient = useQueryClient();
  const create = useMutation({
    ...createLocationMutation(),
    onSuccess: async (location) => {
      await queryClient.invalidateQueries({ queryKey: listLocationsQueryKey() });
      move.mutate(location.id);
    },
    onError: (error) => toast.danger("The Location wasn't made", { description: errorMessage(error) }),
  });
  const list = locations.data ?? [];
  const name = query.trim();
  const taken = list.some((l) => l.parent_id == null && l.name.trim().toLowerCase() === name.toLowerCase());
  const groups: SearchMenuGroup[] = [
    ...(name && !taken
      ? [
          {
            items: [
              {
                value: "new",
                label: `New Location “${name}” at the top`,
                icon: Plus,
                onSelect: () => create.mutate({ body: { name, parent_id: null } }),
              },
            ],
          },
        ]
      : []),
    {
      heading: "Locations",
      items: list.map((location) => ({
        value: String(location.id),
        label: location.name,
        icon: MapPin,
        depth: location.path.length - 1,
        keywords: [pathText(location)],
        onSelect: () => move.mutate(location.id),
      })),
    },
    {
      fixed: true,
      items: [{ value: "none", label: "No Location", icon: MapPinOff, onSelect: () => move.mutate(null) }],
    },
  ];
  return (
    <SearchMenu
      trigger={
        <Button variant="outline" icon={MapPin} busy={move.isPending || create.isPending}>
          {label}
        </Button>
      }
      label={label}
      placeholder="Find or add a Location"
      groups={groups}
      query={query}
      onQueryChange={setQuery}
      loading={locations.isPending}
      error={locations.isError ? "Couldn't load the Locations." : undefined}
      onRetry={() => void locations.refetch()}
      empty={list.length === 0 ? "There are no Locations yet." : "No Location matches."}
    />
  );
}
