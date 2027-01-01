// The Images section ("Release · Images of a box set"). Images belong to the
// Release's own packaging or to one of its Media, in order within each, and
// each group is a set that images are added to, moved in and opened from.
// The Front is the Release's cover; a Medium never has one. Changes here save
// at once, one request each, so the section isn't one of the edit-and-save
// sections.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import {
  Button,
  Card,
  CheckboxField,
  Confirm,
  Dialog,
  Disclosure,
  Field,
  Form,
  ImagePicks,
  ImageSet,
  ImageViewer,
  Menu,
  MenuItem,
  MenuLabel,
  MenuSeparator,
  Notice,
  RetryButton,
  Select,
  Stack,
  Text,
  TextArea,
  TextField,
  toast,
  WebLink,
} from "kumimono";
import {
  ArrowLeft,
  ArrowRight,
  CloudDownload,
  Disc3,
  ExternalLink,
  Image as ImageIcon,
  ImageOff,
  MessageSquare,
  Star,
  Trash2,
} from "lucide-react";
import { useId, useMemo, useState } from "react";

import type { Image, ImageKind, ImageSource, Medium, Release, SourceImage } from "@/client";
import {
  changeImageMutation,
  deleteImageMutation,
  getReleaseQueryKey,
  importSourceImagesMutation,
  listImagesOptions,
  listImagesQueryKey,
  listSourceImagesOptions,
  reorderImagesMutation,
  uploadImageMutation,
} from "@/client/@tanstack/react-query.gen";
import { moved } from "@/components/release/editing";
import { mediumName } from "@/components/release/tracklist";
import { errorMessage } from "@/lib/format";
import { ifMatch, isStale } from "@/lib/revision";

export const kindNames: Record<ImageKind, string> = {
  front: "Front",
  back: "Back",
  spine: "Spine",
  inlay: "Inlay",
  booklet: "Booklet",
  obi: "Obi",
  sleeve_front: "Sleeve front",
  sleeve_back: "Sleeve back",
  cd: "CD",
  other: "Other",
};

const kinds = Object.keys(kindNames) as ImageKind[];

type Source = Exclude<ImageSource, "upload">;

/**
 * The sources images import from. The Cover Art Archive is MusicBrainz's
 * artwork store, and people look for it as MusicBrainz (#435), so it's
 * named that, with the archive's name beside it where there's room.
 */
const sources: Record<
  Source,
  { name: string; store?: string; linked: (release: Release) => boolean; hint: string }
> = {
  cover_art_archive: {
    name: "MusicBrainz",
    store: "Cover Art Archive",
    linked: (release) => !!release.musicbrainz_id,
    hint: "Link a MusicBrainz release on Sources first",
  },
  discogs: {
    name: "Discogs",
    linked: (release) => release.discogs_id != null,
    hint: "Link a Discogs release on Sources first",
  },
  // Albums found by the Release's barcode, or its artist and title: it
  // needs no link (#436).
  apple_music: {
    name: "Apple Music",
    linked: () => true,
    hint: "",
  },
};

const sourceOrder: Source[] = ["cover_art_archive", "discogs", "apple_music"];

/** "MusicBrainz (Cover Art Archive)", or just the name. */
const sourceLabel = (source: Source) => {
  const { name, store } = sources[source];
  return store ? `${name} (${store})` : name;
};

type Group = { medium: Medium | null; images: Image[] };

/** The Release's own images, then each Medium's, in Medium order. */
function groupsOf(release: Release, images: Image[]): Group[] {
  return [
    { medium: null, images: images.filter((i) => i.medium_id == null) },
    ...release.media.map((medium) => ({ medium, images: images.filter((i) => i.medium_id === medium.id) })),
  ];
}

const groupName = (group: Group) => (group.medium ? mediumName(group.medium) : "Release Packaging");

function useImages(release: Release) {
  return useQuery(listImagesOptions({ path: { id: release.id } }));
}

/** After a change: the images, and the Release (its front may have moved). */
function useRefresh(release: Release) {
  const queryClient = useQueryClient();
  return () => {
    void queryClient.invalidateQueries({ queryKey: listImagesQueryKey({ path: { id: release.id } }) });
    void queryClient.invalidateQueries({ queryKey: getReleaseQueryKey({ path: { id: release.id } }) });
  };
}

/** A Release of more Media than this keeps those without images out of the way. */
const fewMedia = 2;

export function ImagesSection({ release }: { release: Release }) {
  const images = useImages(release);
  const [importing, setImporting] = useState<Source>();
  const [viewing, setViewing] = useState(false);
  const [index, setIndex] = useState(0);
  const [changing, setChanging] = useState<Image>();
  const [deleting, setDeleting] = useState<Image>();
  const upload = useUpload(release);
  const actions = useImageActions(release);
  const groups = groupsOf(release, images.data?.images ?? []);
  // In the order they show, so that Next goes to the next one on the page.
  const ordered = groups.flatMap((group) => group.images);
  const folds = (group: Group) =>
    release.media.length > fewMedia && group.medium !== null && group.images.length === 0;
  const folded = groups.filter(folds);

  const set = (group: Group) => (
    <ImageSet
      key={group.medium?.id ?? "release"}
      label={groupName(group)}
      placeholder={ImageOff}
      empty={group.medium === null ? "No images yet. Add the scans or photos of its Packaging." : undefined}
      images={group.images.map((image, at) => ({
        id: String(image.id),
        label: kindNames[image.kind],
        detail: image.comment ?? undefined,
        src: image.thumbnails.small,
        srcSet: `${image.thumbnails.small} 256w, ${image.thumbnails.large} 512w`,
        round: image.kind === "cd",
        menu: (
          <>
            {image.source !== "upload" && <MenuLabel>From {sourceLabel(image.source)}</MenuLabel>}
            <MenuItem icon={MessageSquare} onSelect={() => setChanging(image)}>
              Kind and comment…
            </MenuItem>
            {group.medium === null && image.kind !== "front" && (
              <MenuItem icon={Star} onSelect={() => actions.change(image, { kind: "front" })}>
                Make it the Front
              </MenuItem>
            )}
            <MenuItem icon={ArrowLeft} disabled={at === 0} onSelect={() => actions.move(group, at, at - 1)}>
              Move earlier
            </MenuItem>
            <MenuItem
              icon={ArrowRight}
              disabled={at === group.images.length - 1}
              onSelect={() => actions.move(group, at, at + 1)}
            >
              Move later
            </MenuItem>
            {groups.length > 1 && (
              <>
                <MenuSeparator />
                <MenuLabel>Move to</MenuLabel>
                {groups
                  .filter((other) => other !== group)
                  .map((other) => (
                    <MenuItem
                      icon={Disc3}
                      key={other.medium?.id ?? "release"}
                      onSelect={() =>
                        actions.change(image, {
                          medium_id: other.medium?.id ?? null,
                          ...(other.medium && image.kind === "front" ? { kind: "other" as const } : {}),
                        })
                      }
                    >
                      {groupName(other)}
                    </MenuItem>
                  ))}
              </>
            )}
            <MenuSeparator />
            <MenuItem icon={Trash2} danger onSelect={() => setDeleting(image)}>
              Delete…
            </MenuItem>
          </>
        ),
      }))}
      onOpen={(id) => {
        setIndex(ordered.findIndex((image) => String(image.id) === id));
        setViewing(true);
      }}
      add={{
        accept: "image/jpeg,image/png,image/webp,image/gif",
        busy: upload.into === (group.medium?.id ?? null),
        onFiles: (files) => void upload.send(group, files),
      }}
    />
  );

  return (
    <Card
      icon={ImageIcon}
      title="Images"
      actions={<ImportMenu release={release} onImport={setImporting} />}
      footer="The Front is the cover Browse shows, and the one embedded in Holdings that embed cover art. A Medium's images follow its own sleeve."
    >
      {images.isPending ? (
        <ImageSet label="Release Packaging" images={[]} onOpen={() => {}} loading />
      ) : images.isError ? (
        <Notice
          tone="danger"
          title="Couldn't load the images"
          actions={<RetryButton onClick={() => void images.refetch()} />}
        >
          {errorMessage(images.error)}
        </Notice>
      ) : (
        <>
          {groups.filter((group) => !folds(group)).map(set)}
          {folded.length > 0 && (
            <Disclosure label={`${folded.length} ${folded.length === 1 ? "Medium" : "Media"} without images`}>
              <Stack>{folded.map(set)}</Stack>
            </Disclosure>
          )}
        </>
      )}
      <ImageViewer
        open={viewing && ordered.length > 0}
        onOpenChange={setViewing}
        title={`Images of ${release.title.display.value}`}
        images={ordered.map((image) => ({
          src: image.url,
          alt: kindNames[image.kind],
          caption: [kindNames[image.kind], image.comment].filter(Boolean).join(" · "),
          width: image.width,
          height: image.height,
        }))}
        index={Math.min(index, Math.max(0, ordered.length - 1))}
        onIndexChange={setIndex}
        actions={<OpenOriginal image={ordered[index]} />}
      />
      {changing && (
        <ImageDialog key={changing.id} release={release} image={changing} onClose={() => setChanging(undefined)} />
      )}
      <Confirm
        open={deleting !== undefined}
        onOpenChange={() => setDeleting(undefined)}
        title={`Delete the ${deleting ? kindNames[deleting.kind] : ""} image?`}
        description={`${deleting?.comment ? `“${deleting.comment}”. ` : ""}This can't be undone.`}
        action="Delete image"
        cancel="Cancel"
        danger
        busy={actions.removing}
        onConfirm={() => deleting && actions.remove(deleting, () => setDeleting(undefined))}
      />
      {importing && (
        <SourceImport key={importing} release={release} source={importing} onClose={() => setImporting(undefined)} />
      )}
    </Card>
  );
}

function OpenOriginal({ image }: { image: Image | undefined }) {
  if (!image) return null;
  return (
    <Button icon={ExternalLink} link={<WebLink href={image.url} />}>
      Open the original
    </Button>
  );
}

/** What changes an image without asking anything: its group, its place, and deleting it. */
function useImageActions(release: Release) {
  const refresh = useRefresh(release);
  const onError = (error: unknown) => toast.danger(errorMessage(error));
  const change = useMutation({ ...changeImageMutation(), onSuccess: refresh, onError });
  // The order the images were listed in: a reorder from it is refused if
  // anyone reordered them meanwhile (#283), and Reload lists them afresh.
  const orderRevision = useImages(release).data?.order_revision;
  const reorder = useMutation({
    ...reorderImagesMutation(),
    onSuccess: refresh,
    onError: (error) =>
      isStale(error)
        ? toast.danger("The images were reordered elsewhere meanwhile.", {
            description: "Reload to see their order now, then move this one again.",
            action: { label: "Reload", icon: "retry", onClick: refresh },
          })
        : onError(error),
  });
  const remove = useMutation({ ...deleteImageMutation(), onError });
  return {
    change: (image: Image, body: { kind?: ImageKind; medium_id?: number | null }) =>
      change.mutate({ path: { id: release.id, image_id: image.id }, body }),
    move: (group: Group, from: number, to: number) =>
      reorder.mutate({
        path: { id: release.id },
        headers: orderRevision === undefined ? undefined : ifMatch(orderRevision),
        body: { medium_id: group.medium?.id ?? null, image_ids: moved(group.images.map((i) => i.id), from, to) },
      }),
    removing: remove.isPending,
    remove: (image: Image, done: () => void) =>
      remove.mutate(
        { path: { id: release.id, image_id: image.id } },
        {
          onSuccess: () => {
            refresh();
            toast.success(`${kindNames[image.kind]} image deleted`);
          },
          onSettled: done,
        },
      ),
  };
}

function ImportMenu({ release, onImport }: { release: Release; onImport: (source: Source) => void }) {
  return (
    <Menu align="end" trigger={<Button icon={CloudDownload} size="sm">Import</Button>}>
      {sourceOrder.map((source) => {
        const { name, store, linked, hint } = sources[source];
        // An unlinked source isn't a dead item: it says what to do, and
        // takes the User there, which a tooltip couldn't do on touch.
        return linked(release) ? (
          <MenuItem icon={CloudDownload} key={source} detail={store} onSelect={() => onImport(source)}>
            {name}
          </MenuItem>
        ) : (
          <MenuItem
            icon="link"
            key={source}
            detail={[store, hint].filter(Boolean).join(" · ")}
            link={<Link to="/releases/$id" params={{ id: release.id }} search={{ tab: "sources" }} />}
          >
            {name}
          </MenuItem>
        );
      })}
    </Menu>
  );
}

/** The kind a new image in a group most likely is. */
function guessKind(group: Group): ImageKind {
  const likely = group.medium === null ? "front" : "cd";
  return group.images.some((i) => i.kind === likely) ? "other" : likely;
}

/** Uploads files into a group, and which group that is while it runs: a Medium's id, or `null` for the packaging. */
function useUpload(release: Release) {
  const refresh = useRefresh(release);
  const upload = useMutation({ ...uploadImageMutation() });
  const [into, setInto] = useState<number | null>();

  const send = async (group: Group, files: File[]) => {
    const medium = group.medium?.id;
    setInto(medium ?? null);
    let added = 0;
    for (const [i, file] of files.entries()) {
      // Only the first upload can be the guessed front or disc face.
      const kind = i === 0 ? guessKind(group) : "other";
      try {
        await upload.mutateAsync({ path: { id: release.id }, body: { file, kind, medium_id: medium } });
        added++;
      } catch (error) {
        toast.danger(`${file.name}: ${errorMessage(error)}`);
      }
    }
    setInto(undefined);
    refresh();
    if (added) toast.success(added === 1 ? "Image added" : `${added} images added`);
  };

  return { into, send };
}

/** What an image is and shows. */
function ImageDialog({ release, image, onClose }: { release: Release; image: Image; onClose: () => void }) {
  const form = useId();
  const refresh = useRefresh(release);
  const [kind, setKind] = useState(image.kind);
  const [comment, setComment] = useState(image.comment ?? "");
  const change = useMutation({
    ...changeImageMutation(),
    onSuccess: () => {
      refresh();
      onClose();
    },
  });
  // A Medium never has a front.
  const allowed = image.medium_id == null ? kinds : kinds.filter((k) => k !== "front");
  const dirty = kind !== image.kind || comment.trim() !== (image.comment ?? "");
  return (
    <Dialog
      open
      onOpenChange={onClose}
      title={`${kindNames[image.kind]} image`}
      dirty={dirty}
      discardName="the image"
      action={
        <Button icon="check" variant="primary" type="submit" form={form} disabled={!dirty} busy={change.isPending}>
          Save
        </Button>
      }
      notice={
        change.error && (
          <Notice tone="danger" title="Couldn't save the image">
            {errorMessage(change.error)}
          </Notice>
        )
      }
    >
      <Form
        id={form}
        dirty={dirty}
        onSubmit={() =>
          change.mutate({
            path: { id: release.id, image_id: image.id },
            body: { kind, comment: comment.trim() || null },
          })
        }
      >
        <Field label="Kind">
          <Select
            options={allowed.map((k) => ({ value: k, label: kindNames[k] }))}
            value={kind}
            onValueChange={(value) => value && setKind(value as ImageKind)}
          />
        </Field>
        <Field label="Comment" optional hint="What the image shows, such as “Booklet, pages 2–3”.">
          <TextArea value={comment} onValueChange={setComment} />
        </Field>
      </Form>
    </Dialog>
  );
}

/** What a source has for the Release, to pick and import. */
function SourceImport({
  release,
  source,
  onClose,
}: {
  release: Release;
  source: Source;
  onClose: () => void;
}) {
  const albums = source === "apple_music";
  // Apple Music's storefront, when the User asked for another.
  const [storefront, setStorefront] = useState<string>();
  const list = useQuery(
    listSourceImagesOptions({ path: { id: release.id, source }, query: storefront ? { storefront } : undefined }),
  );
  const [picked, setPicked] = useState<string[]>([]);
  const [setFront, setSetFront] = useState(false);
  const refresh = useRefresh(release);
  const run = useMutation({
    ...importSourceImagesMutation(),
    onSuccess: (result) => {
      refresh();
      const added = result.added.length;
      toast.success(added === 1 ? "1 image added" : `${added} images added`);
      for (const skip of result.skipped) {
        if (skip.reason === "failed") toast.danger(skip.message ?? `${skip.source_id} failed`);
      }
      onClose();
    },
  });
  const candidates: SourceImage[] = list.data?.images ?? [];
  const available = candidates.filter((c) => c.image_id == null);
  const hasFront = useMemo(
    () => candidates.some((c) => c.kind === "front" || c.types.some((t) => /front|primary/i.test(t))),
    [candidates],
  );
  const { name, store } = sources[source];
  const byBarcode = (c: SourceImage) => c.album?.found_by === "barcode";
  const groups = albums
    ? [
        { label: "Same barcode", images: candidates.filter(byBarcode) },
        { label: "Same artist and title", images: candidates.filter((c) => !byBarcode(c)) },
      ].filter((group) => group.images.length > 0 || list.isPending)
    : [{ label: `Images from ${name}`, images: candidates }];

  return (
    <Dialog
      open
      onOpenChange={onClose}
      size="lg"
      title={`Images from ${name}`}
      description={
        albums
          ? "Albums with this Release's barcode, then ones found by its artist and title. Pick your edition's artwork: the first you pick becomes the Front if the Release has none. Ones already added are ticked and faded."
          : `${store ? `From the ${store}, MusicBrainz's artwork store. ` : ""}Pick the images to add. Ones already added are ticked and faded.`
      }
      secondary={
        !albums && (
          <Button
            icon={CloudDownload}
            disabled={available.length === 0 || run.isPending}
            onClick={() =>
              run.mutate({ path: { id: release.id, source }, body: { images: "all", set_front: setFront } })
            }
          >
            Import all {available.length}
          </Button>
        )
      }
      action={
        <Button
          icon={CloudDownload}
          variant="primary"
          disabled={picked.length === 0}
          busy={run.isPending}
          onClick={() =>
            run.mutate({
              path: { id: release.id, source },
              body: {
                images: picked,
                set_front: setFront,
                ...(albums && list.data?.storefront ? { storefront: list.data.storefront } : {}),
              },
            })
          }
        >
          {["Import", picked.length || "", picked.length === 1 ? "image" : "images"].filter(Boolean).join(" ")}
        </Button>
      }
      notice={
        run.error && (
          <Notice tone="danger" title="Nothing was imported">
            {errorMessage(run.error)}
          </Notice>
        )
      }
    >
      <Stack>
        {albums && list.data?.storefront && (
          <StorefrontForm
            key={list.data.storefront}
            storefront={list.data.storefront}
            busy={list.isFetching}
            onChange={(next) => {
              setPicked([]);
              setStorefront(next);
            }}
          />
        )}
        {list.isError ? (
          <Notice
            tone="danger"
            title={`Couldn't ask ${name}`}
            actions={<RetryButton onClick={() => void list.refetch()} />}
          >
            {errorMessage(list.error)}
          </Notice>
        ) : !list.isPending && candidates.length === 0 ? (
          <Text muted>
            {albums
              ? `Apple Music's ${list.data.storefront?.toUpperCase() ?? ""} store has no album with this Release's barcode or name.`
              : `${name} has no images of this release.`}
          </Text>
        ) : (
          groups.map(({ label, images }) => (
            <ImagePicks
              key={label}
              label={label}
              hideLabel={!albums}
              placeholder={ImageOff}
              loading={list.isPending}
              images={images.map(pickable)}
              value={picked.filter((id) => images.some((c) => c.source_id === id))}
              onValueChange={(ids) =>
                setPicked([...picked.filter((id) => !images.some((c) => c.source_id === id)), ...ids])
              }
            />
          ))
        )}
        {hasFront && release.front_image && (
          <CheckboxField
            label={`Make ${name}'s front this Release's Front`}
            checked={setFront}
            onCheckedChange={setSetFront}
          />
        )}
      </Stack>
    </Dialog>
  );
}

/** A source's image as a tile to pick; an Apple Music album says what tells its edition apart. */
function pickable(image: SourceImage) {
  const { album } = image;
  const size = image.width && image.height ? `${image.width} × ${image.height}` : undefined;
  return {
    id: image.source_id,
    // Nothing to load shows the placeholder.
    src: image.thumbnail_url ?? "data:,",
    referrerPolicy: "no-referrer" as const,
    label: album ? album.title : kindNames[image.kind],
    detail: album ? album.artist : image.types.join(", ") || undefined,
    meta: album
      ? [album.year, album.track_count != null && `${album.track_count} tracks`].filter(Boolean).join(" · ")
      : size,
    already: image.image_id != null ? "Imported" : undefined,
  };
}

/** Apple Music's storefront: results differ by store. */
function StorefrontForm({
  storefront,
  busy,
  onChange,
}: {
  storefront: string;
  busy: boolean;
  onChange: (storefront: string) => void;
}) {
  const [value, setValue] = useState(storefront.toUpperCase());
  const valid = /^[a-z]{2}$/i.test(value.trim());
  return (
    <Form label="Apple Music store" onSubmit={() => onChange(value.trim().toLowerCase())}>
      <Field
        label="Apple Music store"
        error={valid ? undefined : "A store is two letters, such as JP."}
        actions={
          <Button icon="search" type="submit" busy={busy}>
            Search this store
          </Button>
        }
      >
        <TextField mono value={value} maxLength={2} onValueChange={(next) => setValue(next.toUpperCase())} />
      </Field>
    </Form>
  );
}
