// What can be done to a Location: make one, change its name and notes,
// move it under another (or to the top), and delete it when it is empty.
// `PUT /api/locations/{id}` replaces the whole Location, so every change
// sends its name, notes and parent as they are, with the one change made.

import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { Button, Combobox, Confirm, Dialog, Field, Form, Notice, SearchMenu, TextArea, TextField, toast } from "kumimono";
import { MapPin } from "lucide-react";
import { useEffect, useId, useState } from "react";

import type { Location, LocationInput } from "@/client";
import {
  createLocationMutation,
  deleteLocationMutation,
  listLocationsQueryKey,
  getLocationOptions,
  replaceLocationMutation,
} from "@/client/@tanstack/react-query.gen";
import { StaleNotice } from "@/components/stale-notice";
import { locationOptions } from "@/components/locations/location-picker";
import { subtreeOf } from "@/components/locations/tree";
import { pathText, useLocations } from "@/lib/catalogue";
import { errorMessage } from "@/lib/format";
import { ifMatch, isStale, staleMessage } from "@/lib/revision";
import { on } from "@/live/invalidations";

/** The Location as `PUT` takes it, with `change` made. */
function inputOf(location: Location, change: Partial<LocationInput> = {}): LocationInput {
  return { name: location.name, notes: location.notes ?? null, parent_id: location.parent_id ?? null, ...change };
}

/** Change a Location; the tree, its Copies' paths and the Location itself refetch. */
export function useChangeLocation() {
  const queryClient = useQueryClient();
  return useMutation({
    ...replaceLocationMutation(),
    onSuccess: () => {
      for (const id of ["listLocations", "getLocation", "listCopies"] as const) {
        void queryClient.invalidateQueries({ queryKey: on(id) });
      }
    },
  });
}

/** Move a Location under another, or to the top; says how it went. */
export function useMoveLocation() {
  const change = useChangeLocation();
  const locations = useLocations();
  return (location: Location, parentId: number | null) => {
    const parent = parentId == null ? undefined : locations.byId.get(parentId);
    change.mutate(
      { path: { id: location.id }, headers: ifMatch(location.revision), body: inputOf(location, { parent_id: parentId }) },
      {
        onSuccess: () => toast(`Moved ${location.name} ${parent ? `into ${pathText(parent)}` : "to the top"}`),
        onError: (error) =>
          toast.danger(`${location.name} wasn't moved`, {
            description: isStale(error) ? staleMessage("Location") : errorMessage(error),
          }),
      },
    );
  };
}

export function NewLocationDialog({
  open,
  onOpenChange,
  parentId,
  onMade,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** Where it goes to begin with: inside this one, or at the top. */
  parentId: number | null;
  onMade: (location: Location) => void;
}) {
  const form = useId();
  const queryClient = useQueryClient();
  const locations = useLocations();
  const [name, setName] = useState("");
  const [parent, setParent] = useState<number | null>(parentId);
  const [notes, setNotes] = useState("");
  useEffect(() => {
    if (open) {
      setName("");
      setNotes("");
      setParent(parentId);
    }
  }, [open, parentId]);
  const create = useMutation({
    ...createLocationMutation(),
    onSuccess: async (made) => {
      await queryClient.invalidateQueries({ queryKey: listLocationsQueryKey() });
      toast(`Location ${pathText(made)} made`);
      onOpenChange(false);
      onMade(made);
    },
  });
  useEffect(() => {
    if (!open) create.reset();
  }, [open]);
  const where = parent == null ? undefined : locations.byId.get(parent);
  return (
    <Dialog
      open={open}
      onOpenChange={onOpenChange}
      title="New Location"
      description="A room, a shelf, a box: anywhere Copies are kept. Locations are shared by every Collection."
      dirty={!!name.trim() || !!notes.trim()}
      discardName="the new Location"
      notice={create.error ? <Notice tone="danger">{errorMessage(create.error)}</Notice> : undefined}
      action={
        <Button icon="add" variant="primary" type="submit" form={form} disabled={!name.trim()} busy={create.isPending}>
          Create Location
        </Button>
      }
    >
      <Form
        id={form}
        onSubmit={() => {
          if (name.trim()) create.mutate({ body: { name: name.trim(), parent_id: parent, notes: notes.trim() || null } });
        }}
      >
        <Field label="Name">
          <TextField value={name} maxLength={200} placeholder="Shelf 3" onValueChange={setName} />
        </Field>
        <Field label="Inside">
          <Combobox
            icon={MapPin}
            value={parent == null ? undefined : String(parent)}
            onValueChange={(id) => setParent(id === undefined ? null : Number(id))}
            groups={[{ options: locationOptions(locations.data ?? []) }]}
            valueLabel={where && pathText(where)}
            placeholder="At the top"
            searchPlaceholder="Find a Location"
            clear="At the top"
            empty={locations.data?.length === 0 ? "There are no Locations yet." : "No Location matches."}
          />
        </Field>
        <Field label="Notes" optional>
          <TextArea value={notes} placeholder="Top row, by the window" onValueChange={setNotes} />
        </Field>
      </Form>
    </Dialog>
  );
}

/** "Move": the Locations, without the Location itself and what's inside it, and the top. */
export function MoveLocationButton({ location }: { location: Location }) {
  const locations = useLocations();
  const move = useMoveLocation();
  const list = locations.data ?? [];
  const exclude = subtreeOf(location.id, list);
  const parentId = location.parent_id ?? null;
  const moveTo = (id: number | null) => {
    if (id !== parentId) move(location, id);
  };
  return (
    <SearchMenu
      trigger={<Button icon={MapPin}>Move</Button>}
      label={`Move ${location.name}`}
      placeholder="Find a Location"
      empty="No Location matches."
      groups={[
        {
          items: locationOptions(list, (l) => exclude.has(l.id)).map((option) => ({
            ...option,
            checked: Number(option.value) === parentId,
            onSelect: () => moveTo(Number(option.value)),
          })),
        },
        {
          fixed: true,
          items: [{ value: "top", label: "At the top", checked: parentId === null, onSelect: () => moveTo(null) }],
        },
      ]}
    />
  );
}

type DialogProps = { location: Location; open: boolean; onOpenChange: (open: boolean) => void };

/**
 * Saves one change to a Location from a dialog, from the Location as it was
 * when the dialog opened. Refused because someone changed it meanwhile, the
 * dialog offers Reload: the next save then starts from theirs.
 */
function useSaveFrom({ location, open, onOpenChange }: DialogProps, started: () => void) {
  const queryClient = useQueryClient();
  const change = useChangeLocation();
  const [base, setBase] = useState(location);
  useEffect(() => {
    if (!open) return;
    started();
    setBase(location);
    change.reset();
    // Only when it opens: the save starts from the Location as it was then.
  }, [open]);
  const reload = async () => {
    setBase(await queryClient.fetchQuery({ ...getLocationOptions({ path: { id: location.id } }), staleTime: 0 }));
    change.reset();
  };
  const stale = isStale(change.error);
  return {
    busy: change.isPending,
    stale: stale ? <StaleNotice what="Location" onReload={reload} /> : null,
    refused: change.error && !stale ? <Notice tone="danger">{errorMessage(change.error)}</Notice> : undefined,
    save: (input: Partial<LocationInput>, said: string) =>
      change.mutate(
        { path: { id: location.id }, headers: ifMatch(base.revision), body: inputOf(base, input) },
        {
          onSuccess: () => {
            toast(said);
            onOpenChange(false);
          },
        },
      ),
  };
}

/** Its name and its notes. */
export function EditLocationDialog(props: DialogProps) {
  const { location, open, onOpenChange } = props;
  const form = useId();
  const [name, setName] = useState(location.name);
  const [notes, setNotes] = useState(location.notes ?? "");
  const { busy, stale, refused, save } = useSaveFrom(props, () => {
    setName(location.name);
    setNotes(location.notes ?? "");
  });
  const input = { name: name.trim(), notes: notes.trim() || null };
  const changed = input.name !== location.name || input.notes !== (location.notes ?? null);
  const ready = !!input.name && changed && !stale;
  return (
    <Dialog
      open={open}
      onOpenChange={onOpenChange}
      title={`Edit ${location.name}`}
      dirty={changed}
      discardName={location.name}
      notice={refused}
      action={
        <Button icon="check" variant="primary" type="submit" form={form} disabled={!ready} busy={busy}>
          Save
        </Button>
      }
    >
      <Form id={form} onSubmit={() => ready && save(input, `Saved ${input.name}`)}>
        {stale}
        <Field label="Name">
          <TextField value={name} maxLength={200} onValueChange={setName} />
        </Field>
        <Field label="Notes" optional hint="Where it is, or how its Copies are ordered.">
          <TextArea value={notes} onValueChange={setNotes} />
        </Field>
      </Form>
    </Dialog>
  );
}

export function DeleteLocationDialog({ location, open, onOpenChange }: DialogProps) {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const remove = useMutation({
    ...deleteLocationMutation(),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: listLocationsQueryKey() });
      toast(`Deleted ${location.name}`);
      onOpenChange(false);
      void navigate({
        to: "/locations",
        search: { location: location.parent_id ?? undefined },
        replace: true,
      });
    },
  });
  return (
    <Confirm
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) remove.reset();
      }}
      title={`Delete ${location.name}?`}
      description="Only an empty Location can be deleted: one with no sub-Locations and no Copies."
      action="Delete Location"
      cancel="Cancel"
      danger
      busy={remove.isPending}
      notice={remove.error ? <Notice tone="danger">{errorMessage(remove.error)}</Notice> : undefined}
      onConfirm={() => remove.mutate({ path: { id: location.id } })}
    />
  );
}
