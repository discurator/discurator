// A Copy's own photos (#85), in the Copy Sheet: a set of thumbnails, "Add
// Photos" (a phone offers its camera or its files), and a viewer to read
// one large, caption it, move it earlier or later, or delete it. Each
// change is saved at once, apart from the Copy's form, and the Copy's
// `copy_changed` refetches the list on every page showing it.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Button,
  Confirm,
  Field,
  Form,
  ImageSet,
  ImageViewer,
  Notice,
  RetryButton,
  Row,
  Stack,
  TextField,
  toast,
} from "kumimono";
import { ImageOff, Trash2 } from "lucide-react";
import { useState } from "react";

import type { Copy, CopyPhoto } from "@/client";
import {
  changeCopyPhotoMutation,
  deleteCopyPhotoMutation,
  listCopyPhotosOptions,
  listCopyPhotosQueryKey,
  reorderCopyPhotosMutation,
  uploadCopyPhotoMutation,
} from "@/client/@tanstack/react-query.gen";
import { moved } from "@/components/release/editing";
import { errorMessage } from "@/lib/format";
import { on } from "@/live/invalidations";

export function CopyPhotos({ copy, readOnly }: { copy: Copy; readOnly: boolean }) {
  const queryClient = useQueryClient();
  const photos = useQuery(listCopyPhotosOptions({ path: { id: copy.id } }));
  const list = photos.data ?? [];
  const [viewing, setViewing] = useState<number | null>(null);
  const upload = useMutation({ ...uploadCopyPhotoMutation() });
  const [busy, setBusy] = useState(false);

  // Live updates refetch these too, but not while the stream is down.
  const settle = () => {
    void queryClient.invalidateQueries({ queryKey: listCopyPhotosQueryKey({ path: { id: copy.id } }) });
    for (const id of ["getCopy", "listCopies"] as const) void queryClient.invalidateQueries({ queryKey: on(id) });
  };

  const send = async (files: File[]) => {
    setBusy(true);
    let added = 0;
    for (const file of files) {
      try {
        await upload.mutateAsync({ path: { id: copy.id }, body: { file } });
        added++;
      } catch (error) {
        toast.danger(`${file.name}: ${errorMessage(error)}`);
      }
    }
    setBusy(false);
    settle();
    if (added) toast.success(added === 1 ? "Photo added" : `${added} Photos added`);
  };

  if (photos.isError && !photos.data) {
    return (
      <Notice
        tone="danger"
        title="Couldn't load the Photos"
        actions={<RetryButton onClick={() => void photos.refetch()} />}
      >
        {errorMessage(photos.error)}
      </Notice>
    );
  }
  const photo = viewing == null ? undefined : list[viewing];
  return (
    <>
      <ImageSet
        label="Photos"
        loading={photos.isPending}
        placeholder={ImageOff}
        empty={
          readOnly
            ? "No Photos of this Copy."
            : "Photos of this Copy alone: damage, a signature, a sticker, its Condition."
        }
        images={list.map((one, index) => ({
          id: String(one.id),
          label: `Photo ${index + 1}`,
          detail: one.caption ?? undefined,
          src: one.thumbnails.small,
        }))}
        onOpen={(id) => setViewing(list.findIndex((one) => String(one.id) === id))}
        // `image/*` lets a phone offer its camera as well as its files.
        add={
          readOnly
            ? undefined
            : { label: "Add Photos", accept: "image/*", busy, onFiles: (files) => void send(files) }
        }
      />
      <ImageViewer
        open={photo !== undefined}
        onOpenChange={(open) => !open && setViewing(null)}
        title={`Photos of ${copy.release.title.display.value}`}
        images={list.map((one, index) => ({
          src: one.url,
          alt: one.caption ?? `Photo ${index + 1}`,
          // Anyone who may change the caption has it in a field.
          caption: readOnly ? one.caption : undefined,
          width: one.width,
          height: one.height,
        }))}
        index={photo ? viewing! : 0}
        onIndexChange={setViewing}
      >
        {photo && !readOnly && (
          <PhotoControls
            key={photo.id}
            copy={copy}
            photo={photo}
            photos={list}
            onIndex={setViewing}
            onChanged={settle}
          />
        )}
      </ImageViewer>
    </>
  );
}

/** Under a photo in the viewer: its caption, its place, and deleting it. */
function PhotoControls({
  copy,
  photo,
  photos,
  onIndex,
  onChanged,
}: {
  copy: Copy;
  photo: CopyPhoto;
  photos: CopyPhoto[];
  onIndex: (index: number | null) => void;
  onChanged: () => void;
}) {
  const [caption, setCaption] = useState(photo.caption ?? "");
  const [confirming, setConfirming] = useState(false);
  const index = photos.indexOf(photo);
  const change = useMutation({
    ...changeCopyPhotoMutation(),
    onSuccess: () => {
      onChanged();
      toast.success("Caption saved");
    },
  });
  const reorder = useMutation({ ...reorderCopyPhotosMutation(), onSuccess: onChanged });
  const remove = useMutation({
    ...deleteCopyPhotoMutation(),
    onSuccess: () => {
      onChanged();
      toast.success("Photo deleted");
      onIndex(null);
    },
  });
  const move = (by: -1 | 1) =>
    reorder.mutate(
      { path: { id: copy.id }, body: { photo_ids: moved(photos, index, index + by).map((one) => one.id) } },
      { onSuccess: () => onIndex(index + by) },
    );
  const error = change.error ?? reorder.error;

  return (
    <Stack>
      <Form
        label="Caption"
        onSubmit={() =>
          change.mutate({ path: { id: copy.id, photo_id: photo.id }, body: { caption: caption.trim() || null } })
        }
      >
        <Field
          label="Caption"
          actions={
            <Button icon="check" type="submit" busy={change.isPending} disabled={caption.trim() === (photo.caption ?? "")}>
              Save
            </Button>
          }
        >
          <TextField value={caption} maxLength={200} placeholder="What it shows" onValueChange={setCaption} />
        </Field>
      </Form>
      {error && <Notice tone="danger">{errorMessage(error)}</Notice>}
      <Row
        end={
          <Button variant="danger-subtle" icon={Trash2} onClick={() => setConfirming(true)}>
            Delete Photo
          </Button>
        }
      >
        <Button icon="back" disabled={index === 0 || reorder.isPending} onClick={() => move(-1)}>
          Move earlier
        </Button>
        <Button icon="forward" disabled={index === photos.length - 1 || reorder.isPending} onClick={() => move(1)}>
          Move later
        </Button>
      </Row>
      <Confirm
        open={confirming}
        onOpenChange={setConfirming}
        danger
        title="Delete this Photo?"
        description="The History can bring back its place and caption, but not the picture."
        action="Delete Photo"
        cancel="Cancel"
        busy={remove.isPending}
        notice={remove.error && <Notice tone="danger">{errorMessage(remove.error)}</Notice>}
        onConfirm={() => remove.mutate({ path: { id: copy.id, photo_id: photo.id } })}
      />
    </Stack>
  );
}
