// Collections · list: one card per Collection, with its Copies, how many
// are ripped, its latest covers, its default Media library and where its
// Discogs link stands (not linked, a first import to review, conflicts,
// last pulled). What can be done with it is on its page.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { createFileRoute, Link, useNavigate } from "@tanstack/react-router";
import {
  Badge,
  Button,
  Card,
  Dialog,
  EmptyState,
  Form,
  Grid,
  ListPage,
  Notice,
  PictureStrip,
  RetryButton,
  Skeleton,
  Stat,
  Stats,
  SummaryLine as Line,
  Time,
  toast,
} from "kumimono";
import { Disc3, Layers, Plus } from "lucide-react";
import { useId, useState } from "react";

import type { Collection, DiscogsImport } from "@/client";
import {
  createCollectionMutation,
  getDiscogsImportOptions,
  listCopiesOptions,
} from "@/client/@tanstack/react-query.gen";
import { coverImage, loadError } from "@/components/browse/list-parts";
import { type CollectionDraft, CollectionFields, useLibraryName } from "@/components/collections/collection-form";
import { PagePrimary } from "@/components/shell/page-slots";
import { SummaryLine } from "@/components/shell/summary-line";
import { useCollections } from "@/lib/catalogue";
import { errorMessage, formatNumber } from "@/lib/format";
import { useUserNames } from "@/lib/user-names";
import { on } from "@/live/invalidations";

export const Route = createFileRoute("/_app/collections/")({
  staticData: { title: "Collections" },
  component: Page,
});

function Page() {
  const collections = useCollections();
  const [creating, setCreating] = useState(false);
  const list = collections.data ?? [];
  const copies = list.reduce((sum, c) => sum + c.copy_count, 0);
  const error = collections.isError
    ? loadError("the Collections", collections.error, () => void collections.refetch())
    : undefined;
  return (
    <ListPage>
      <PagePrimary label="New Collection" icon={Plus} onClick={() => setCreating(true)} />
      {collections.data && (
        <SummaryLine items={[plural(list.length, "Collection"), plural(copies, "Copy", "Copies")]} />
      )}
      {collections.isPending ? (
        <Grid size="lg">
          {[0, 1].map((i) => (
            <Card key={i}>
              <Skeleton shape="title" width="1/2" />
              <Skeleton width="1/3" />
              <Skeleton width="2/3" />
              <Skeleton width="3/4" />
            </Card>
          ))}
        </Grid>
      ) : error ? (
        <Notice tone="danger" title={error.title} actions={<RetryButton onClick={error.onRetry} />}>
          {error.description}
        </Notice>
      ) : list.length === 0 ? (
        <EmptyState
          icon={Layers}
          title="No Collections yet"
          actions={
            <Button icon={Plus} onClick={() => setCreating(true)}>
              New Collection
            </Button>
          }
        >
          A Collection holds one User's Copies, and can be linked to their Discogs account.
        </EmptyState>
      ) : (
        <Grid size="lg">
          {list.map((collection, i) => (
            <CollectionCard key={collection.id} collection={collection} covers={i < WITH_COVERS} />
          ))}
        </Grid>
      )}
      <NewCollectionDialog open={creating} onOpenChange={setCreating} />
    </ListPage>
  );
}

function plural(n: number, one: string, many = `${one}s`): string {
  return `${formatNumber(n)} ${n === 1 ? one : many}`;
}

/** How many covers a card shows: those of its latest Copies, of as many Releases. */
const COVERS = 6;

/** How many Collections show their covers: each makes a request, which a page of many can't wait for (#454). */
const WITH_COVERS = 12;

function CollectionCard({ collection, covers }: { collection: Collection; covers: boolean }) {
  const { nameOf } = useUserNames();
  const linked = !!collection.discogs_username;
  const discogsImport = useQuery({
    ...getDiscogsImportOptions({ path: { id: collection.id } }),
    enabled: linked,
  });
  const library = useLibraryName(collection.default_media_library_id);
  // More than it shows, since some may be of the same Release.
  const latest = useQuery({
    ...listCopiesOptions({
      query: { collection_id: [collection.id], sort: "created_at", order: "desc", limit: 2 * COVERS },
    }),
    enabled: covers && collection.copy_count > 0,
  });
  const releases = new Map(latest.data?.copies.map((copy) => [copy.release.id, copy.release]));
  const digital = collection.digital_count;
  const physical = collection.copy_count - digital;
  const run = discogsImport.data;
  const toReview = run?.suggestions.pending ?? 0;
  const conflicts = run?.conflicts ?? 0;
  const ripped = physical > 0 ? Math.round((collection.ripped_count / physical) * 100) : 0;
  return (
    <Card
      icon={Layers}
      title={collection.name}
      link={<Link to="/collections/$id" params={{ id: collection.id }} />}
      badges={
        conflicts > 0 || toReview > 0 ? (
          <>
            {toReview > 0 && <Badge tone="warning">{formatNumber(toReview)} to review</Badge>}
            {conflicts > 0 && <Badge tone="warning">{plural(conflicts, "Discogs conflict")}</Badge>}
          </>
        ) : undefined
      }
      description={`Owner: ${nameOf(collection.owner)}`}
      actions={
        <Button
          icon={Layers}
          size="sm"
          link={<Link to="/collections/$id" params={{ id: collection.id }} />}
          aria-label={`Open ${collection.name}`}
        >
          Open
        </Button>
      }
      footer={
        <Line
          parts={[
            linked ? (
              <>
                Discogs: {collection.discogs_username}, <DiscogsLine run={run} />
              </>
            ) : (
              "Not linked to Discogs"
            ),
            collection.default_media_library_id != null && `Rips into ${library}`,
          ]}
        />
      }
    >
      <Stats>
        <Stat value={formatNumber(collection.copy_count)} label={collection.copy_count === 1 ? "Copy" : "Copies"} />
        {physical > 0 && <Stat value={formatNumber(collection.ripped_count)} label={`ripped, ${ripped}%`} />}
        {digital > 0 && <Stat value={formatNumber(digital)} label="Digital" />}
      </Stats>
      {releases.size > 0 && (
        <PictureStrip
          count={COVERS}
          pictures={[...releases.values()].map((release) => ({
            image: coverImage(release.front_image),
            placeholder: Disc3,
          }))}
        />
      )}
    </Card>
  );
}

/** Where a linked Collection's import and pulls stand, in a line. */
function DiscogsLine({ run }: { run: DiscogsImport | undefined }) {
  if (!run) return "…";
  if (run.state === "not_started") return "not imported yet";
  if (run.state === "running") return "reading the Discogs collection…";
  if (run.suggestions.pending > 0) {
    return `first import: ${formatNumber(run.suggestions.pending)} left to review`;
  }
  if (run.state === "failed" || run.state === "interrupted") return "the last pull stopped";
  if (!run.finished_at) return "synced";
  return (
    <>
      synced <Time value={run.finished_at} display="relative" />
    </>
  );
}

const nothing: CollectionDraft = { name: "", default_media_library_id: null };

function NewCollectionDialog({ open, onOpenChange }: { open: boolean; onOpenChange: (open: boolean) => void }) {
  const form = useId();
  const [draft, setDraft] = useState(nothing);
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const create = useMutation({
    ...createCollectionMutation(),
    onSuccess: (made) => {
      // Only the list: refetching everything at once, a card each, made
      // the page's next load fail under load (#454). Its live event
      // refreshes the rest.
      void queryClient.invalidateQueries({ queryKey: on("listCollections") });
      toast.success(`${made.name} is made`);
      onOpenChange(false);
      setDraft(nothing);
      void navigate({ to: "/collections/$id", params: { id: made.id } });
    },
  });
  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) create.reset();
      }}
      title="New Collection"
      description="You'll own it. Link it to a Discogs account afterwards, if you like."
      notice={create.error ? <Notice tone="danger">{errorMessage(create.error)}</Notice> : undefined}
      action={
        <Button icon="add" variant="primary" type="submit" form={form} disabled={!draft.name.trim()} busy={create.isPending}>
          Create Collection
        </Button>
      }
    >
      <Form
        id={form}
        onSubmit={() =>
          create.mutate({ body: { name: draft.name.trim(), default_media_library_id: draft.default_media_library_id } })
        }
      >
        <CollectionFields draft={draft} onChange={setDraft} />
      </Form>
    </Dialog>
  );
}
