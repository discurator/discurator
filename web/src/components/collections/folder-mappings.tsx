// Folders from Locations (#88), on a linked Collection's Discogs tab: map a
// Location (and the Locations under it) to one of the account's folders, so
// a Copy's Discogs folder follows its Location. Each change is saved at once
// and touches no Copy; then, when Copies in mapped Locations have another
// folder, Apply sets theirs and queues their pushes, once confirmed.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Button,
  Card,
  Confirm,
  Dialog,
  Field,
  Form,
  ItemRow,
  ItemRows,
  Notice,
  Select,
  Stack,
  Text,
  TextList,
  toast,
} from "kumimono";
import { Folder, MapPin, Plus } from "lucide-react";
import { useId, useState } from "react";

import type { Collection, DiscogsFolderMapping } from "@/client";
import {
  applyDiscogsFolderMappingsMutation,
  dismissDroppedDiscogsFolderMappingsMutation,
  getDiscogsFolderMappingsOptions,
  getDiscogsFolderMappingsQueryKey,
  listDiscogsFoldersOptions,
  setDiscogsFolderMappingsMutation,
} from "@/client/@tanstack/react-query.gen";
import { LocationPicker } from "@/components/locations/location-picker";
import { canEdit } from "@/lib/catalogue";
import { errorMessage, formatNumber } from "@/lib/format";
import { keepAnswer } from "@/live/stale";

function copies(n: number): string {
  return `${formatNumber(n)} ${n === 1 ? "Copy" : "Copies"}`;
}

export function FolderMappingsCard({ collection }: { collection: Collection }) {
  const id = collection.id;
  // One the User may only see shows its mappings as they are (#416).
  const editable = canEdit(collection);
  const queryClient = useQueryClient();
  const mappings = useQuery(getDiscogsFolderMappingsOptions({ path: { id } }));
  const folders = useQuery(listDiscogsFoldersOptions({ path: { id } }));
  const folderList = (folders.data?.folders ?? []).filter((f) => f.id !== 0);
  const [location, setLocation] = useState<number | null>(null);
  const [folder, setFolder] = useState<string>();
  const [mapping, setMapping] = useState(false);
  const [removing, setRemoving] = useState<DiscogsFolderMapping>();
  const [applying, setApplying] = useState(false);
  const form = useId();

  const settle = () => void queryClient.invalidateQueries({ queryKey: getDiscogsFolderMappingsQueryKey({ path: { id } }) });
  const save = useMutation({
    ...setDiscogsFolderMappingsMutation(),
    onSuccess: (saved) => {
      keepAnswer(queryClient, getDiscogsFolderMappingsQueryKey({ path: { id } }), saved);
      closeForm();
      setRemoving(undefined);
    },
  });
  const closeForm = () => {
    setMapping(false);
    setLocation(null);
    setFolder(undefined);
  };
  const apply = useMutation({
    ...applyDiscogsFolderMappingsMutation(),
    onSuccess: ({ copies: n }) => {
      void queryClient.invalidateQueries();
      setApplying(false);
      toast.success(`${copies(n)} took their Location's folder. Their pushes are queued.`);
    },
  });
  const dismiss = useMutation({ ...dismissDroppedDiscogsFolderMappingsMutation(), onSuccess: settle });

  const list = mappings.data?.mappings ?? [];
  const put = (next: Pick<DiscogsFolderMapping, "location_id" | "folder_id">[]) =>
    save.mutate({
      path: { id },
      body: { mappings: next.map(({ location_id, folder_id }) => ({ location_id, folder_id })) },
    });
  const add = () => {
    if (location == null || !folder) return;
    put([...list.filter((m) => m.location_id !== location), { location_id: location, folder_id: Number(folder) }]);
  };
  const toApply = mappings.data?.to_apply ?? 0;
  const dropped = mappings.data?.dropped ?? [];

  const refused = save.isError ? <Notice tone="danger">{errorMessage(save.error)}</Notice> : undefined;
  return (
    <Stack>
      {dropped.length > 0 && (
        <Notice
          tone="warning"
          data-testid="dropped-mappings"
          title={`${dropped.length === 1 ? "A folder is" : "Folders are"} gone from Discogs, so ${
            dropped.length === 1 ? "its mapping was" : "their mappings were"
          } removed:`}
          actions={
            editable ? (
              <Button icon="close" busy={dismiss.isPending} onClick={() => dismiss.mutate({ path: { id } })}>
                Dismiss
              </Button>
            ) : undefined
          }
        >
          <TextList items={dropped.map((d) => `${d.location_path.join(" › ")} → ${d.folder_name}`)} />
        </Notice>
      )}
      {toApply > 0 && (
        <Notice
          tone="neutral"
          icon={Folder}
          data-testid="mappings-to-apply"
          actions={editable ? <Button icon="check" onClick={() => setApplying(true)}>Apply to {copies(toApply)}</Button> : undefined}
        >
          {copies(toApply)} in mapped Locations {toApply === 1 ? "has" : "have"} another folder.
        </Notice>
      )}
      <Card
        icon={MapPin}
        title="Folders from Locations"
        description="A Copy's Discogs folder follows its Location: the closest mapped Location, its own or one it is in."
        flush={list.length > 0}
        actions={
          editable ? (
            <Button size="sm" icon={Plus} onClick={() => setMapping(true)}>
              Map a Location
            </Button>
          ) : undefined
        }
      >
        {list.length > 0 ? (
          <ItemRows label="Locations mapped to folders">
            {list.map((m) => (
              <ItemRow
                key={m.location_id}
                icon={MapPin}
                title={m.location_path.join(" › ")}
                detail={m.folder_name}
                onRemove={
                  editable
                    ? () => {
                        save.reset();
                        setRemoving(m);
                      }
                    : undefined
                }
              />
            ))}
          </ItemRows>
        ) : mappings.isError ? (
          <Text tone="danger">{errorMessage(mappings.error)}</Text>
        ) : (
          <Text size="small" muted>
            {mappings.isSuccess ? "No Location is mapped: folders are set on each Copy." : "Loading…"}
          </Text>
        )}
      </Card>
      <Dialog
        open={mapping}
        onOpenChange={(open) => {
          if (open) return;
          closeForm();
          save.reset();
        }}
        size="sm"
        title="Map a Location to a folder"
        description="Copies in the Location, and in those inside it, go in the folder on Discogs."
        dirty={location != null || folder !== undefined}
        notice={refused}
        action={
          <Button
            icon="check"
            variant="primary"
            type="submit"
            form={form}
            disabled={location == null || !folder}
            busy={save.isPending}
          >
            Map
          </Button>
        }
      >
        <Form id={form} onSubmit={add}>
          <Field label="Location">
            <LocationPicker value={location} onChange={setLocation} />
          </Field>
          <Field label="Discogs folder">
            <Select
              options={folderList.map((f) => ({ value: String(f.id), label: f.name, icon: Folder }))}
              value={folder}
              onValueChange={setFolder}
              placeholder="Pick a folder"
            />
          </Field>
        </Form>
      </Dialog>
      <Confirm
        open={!!removing}
        onOpenChange={(open) => {
          if (open) return;
          setRemoving(undefined);
          save.reset();
        }}
        title="Remove this mapping?"
        description={`Copies put in ${removing?.location_path.join(" › ") ?? "the Location"} no longer go in ${removing?.folder_name ?? "its folder"} on Discogs. No Copy changes: each keeps the Discogs folder it has.`}
        action="Remove mapping"
        cancel="Cancel"
        danger
        busy={save.isPending}
        notice={refused}
        onConfirm={() => put(list.filter((other) => other.location_id !== removing?.location_id))}
      />
      <Confirm
        open={applying}
        onOpenChange={(open) => {
          setApplying(open);
          if (!open) apply.reset();
        }}
        title={`Move ${copies(toApply)} to their Locations' folders?`}
        description="Each takes the folder its Location is mapped to, and is pushed to Discogs, which files the item there. The pushes go at Discogs' pace."
        action={`Apply to ${copies(toApply)}`}
        cancel="Cancel"
        busy={apply.isPending}
        notice={apply.isError ? <Notice tone="danger">{errorMessage(apply.error)}</Notice> : undefined}
        onConfirm={() => apply.mutate({ path: { id } })}
      />
    </Stack>
  );
}
