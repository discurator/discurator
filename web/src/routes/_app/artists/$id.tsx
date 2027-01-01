// The Artist page: its name as this User sees it, then its tabs, as the
// Release page has them. Overview has its Name (Original, Variants, sort
// name), Details and the Variants MusicBrainz's aliases offer (when linked),
// each edited on its own (one at a time), beside the Releases credited to it
// and those it appears on. Sources has its links and Snapshots.

import { useMutation, useQuery } from "@tanstack/react-query";
import { createFileRoute, Link, useBlocker, useNavigate } from "@tanstack/react-router";
import {
  Button,
  Confirm,
  DetailColumns,
  DetailPage,
  DiscardConfirm,
  EditCards,
  type EditingCard,
  EmptyState,
  LinkTab,
  LinkTabs,
  MenuItem,
  MoreMenu,
  NarrowPage,
  Notice,
  ObjectHeader,
  ObjectHeaderSkeleton,
  RetryButton,
  Row,
  Stack,
  Tag,
  Text,
  toast,
  WebLink,
  useIsPhone,
} from "kumimono";
import { CloudDownload, GitMerge, LibraryBig, MicVocal, SearchX, Trash2 } from "lucide-react";
import { useState } from "react";

import type { Artist } from "@/client";
import { deleteArtistMutation, getArtistOptions } from "@/client/@tanstack/react-query.gen";
import { artistUrls } from "@/components/artist/input";
import { MergeDialog } from "@/components/artist/merge-dialog";
import { OffersSection } from "@/components/artist/offers";
import { ArtistCounts, ReleasesSection, UncreditedNotice } from "@/components/artist/releases";
import { DetailsSection, NameSection, SourcesTab } from "@/components/artist/sections";
import { ObjectHistory } from "@/components/history/object-history";
import { usePageName } from "@/components/shell/page-slots";
import { errorMessage } from "@/lib/format";
import { useMergedInto } from "@/lib/merged-artists";

export const Route = createFileRoute("/_app/artists/$id")({
  staticData: { title: "Artist", parent: { title: "Artists", to: "/artists" } },
  params: {
    parse: ({ id }) => ({ id: Number(id) }),
    stringify: ({ id }) => ({ id: String(id) }),
  },
  loader: ({ context, params }) => {
    if (Number.isSafeInteger(params.id) && params.id > 0) {
      void context.queryClient.prefetchQuery(getArtistOptions({ path: { id: params.id } }));
    }
  },
  validateSearch: (search: Record<string, unknown>): Search =>
    search.tab === "sources" || search.tab === "history" ? { tab: search.tab } : {},
  component: Page,
});

/** The Overview has none. */
type Search = { tab?: "sources" | "history" };

function Page() {
  const { id } = Route.useParams();
  const valid = Number.isSafeInteger(id) && id > 0;
  const artist = useQuery({ ...getArtistOptions({ path: { id } }), enabled: valid });
  usePageName(artist.data?.name.display.value);

  return <DetailPage>{content()}</DetailPage>;

  function content() {
    if (!valid || (artist.isError && isNotFound(artist.error))) return <Missing id={id} />;
    if (artist.isError) {
      return (
        <Notice
          tone="danger"
          title="Couldn't load the Artist"
          actions={<RetryButton onClick={() => void artist.refetch()} />}
        >
          {errorMessage(artist.error)}
        </Notice>
      );
    }
    if (artist.isPending) return <ObjectHeaderSkeleton />;
    return <ArtistPage key={id} artist={artist.data} />;
  }
}

function isNotFound(error: unknown): boolean {
  return !!error && typeof error === "object" && "code" in error && error.code === "not_found";
}

function Missing({ id }: { id: number }) {
  const into = useMergedInto(id);
  if (into !== undefined) return <Merged into={into} />;
  return (
    <EmptyState
      icon={SearchX}
      title="No such Artist"
      actions={
        <Button icon={LibraryBig} link={<Link to="/browse" />}>Go to Browse</Button>
      }
    >
      It may have been deleted. Its Releases' pages link to every Artist they credit.
    </EmptyState>
  );
}

/** A merged Artist's page, in the session that saw the merge: where it went. */
function Merged({ into }: { into: number }) {
  const kept = useQuery(getArtistOptions({ path: { id: into } }));
  const name = kept.data?.name.display.value;
  return (
    <EmptyState
      icon={GitMerge}
      title={name ? `Merged into ${name}` : "Merged into another Artist"}
      actions={
        <Button icon={MicVocal} link={<Link to="/artists/$id" params={{ id: into }} />}>Go to {name ?? "it"}</Button>
      }
    >
      This Artist was merged into another, which has its Releases, Tracks and links now.
    </EmptyState>
  );
}

function ArtistPage({ artist }: { artist: Artist }) {
  const phone = useIsPhone();
  const [deleting, setDeleting] = useState(false);
  const [merging, setMerging] = useState(false);
  const [editing, setEditing] = useState<EditingCard | null>(null);
  const { tab } = Route.useSearch();
  const dirty = editing?.dirty ?? false;

  // Leaving the page or the tab with changes asks, and so does closing the browser tab.
  const leaving = useBlocker({
    shouldBlockFn: ({ current, next }) =>
      dirty &&
      (current.pathname !== next.pathname || (current.search as Search).tab !== (next.search as Search).tab),
    enableBeforeUnload: () => dirty,
    withResolver: true,
  });

  // An explicit `undefined` in a tab's search keeps Overview from looking
  // current on every tab.
  const tabLink = {
    to: "/artists/$id",
    params: { id: artist.id },
    replace: true,
    activeOptions: { explicitUndefined: true },
  } as const;

  const name = <NameSection artist={artist} />;
  const details = <DetailsSection artist={artist} />;
  const offers = artist.musicbrainz_id ? <OffersSection artist={artist} /> : null;
  const releases = (
    <>
      <ReleasesSection artist={artist} />
      <ReleasesSection artist={artist} role="track" />
    </>
  );
  return (
    <EditCards back={artist.name.display.value} onEditingChange={setEditing}>
      <ArtistHeader artist={artist} onDelete={() => setDeleting(true)} onMerge={() => setMerging(true)} />
      <LinkTabs label="Artist">
        <LinkTab link={<Link {...tabLink} search={{ tab: undefined }} />}>Overview</LinkTab>
        <LinkTab link={<Link {...tabLink} search={{ tab: "sources" }} />}>Sources</LinkTab>
        <LinkTab link={<Link {...tabLink} search={{ tab: "history" }} />}>History</LinkTab>
      </LinkTabs>
      {tab === undefined && <UncreditedNotice artist={artist} />}
      {tab === "sources" ? (
        <SourcesTab artist={artist} />
      ) : tab === "history" ? (
        <NarrowPage>
          <ObjectHistory object="artist" id={artist.id} name={artist.name.display.value} />
        </NarrowPage>
      ) : phone ? (
        <Stack>
          {name}
          {details}
          {offers}
          {releases}
        </Stack>
      ) : (
        <DetailColumns
          start={
            <Stack>
              {name}
              {details}
              {offers}
                </Stack>
          }
          end={<Stack>{releases}</Stack>}
        />
      )}
      <DeleteConfirm artist={artist} open={deleting} onOpenChange={setDeleting} />
      <MergeDialog artist={artist} open={merging} onOpenChange={setMerging} />
      <DiscardConfirm
        open={leaving.status === "blocked"}
        name={editing?.title}
        onKeepEditing={() => leaving.reset?.()}
        onDiscard={() => leaving.proceed?.()}
      />
    </EditCards>
  );
}

function ArtistHeader({
  artist,
  onDelete,
  onMerge,
}: {
  artist: Artist;
  onDelete: () => void;
  onMerge: () => void;
}) {
  const { name, musicbrainz_id, discogs_id } = artist;
  const phone = useIsPhone();
  return (
    <ObjectHeader
      eyebrow="Artist"
      title={name.display.value}
      badges={
        <Stack gap="related">
          {name.display.tag && (
            <Text size="small" muted>
              {name.original} · Original
            </Text>
          )}
          <ArtistCounts artist={artist} />
          <Row>
            {discogs_id != null && (
              <Tag link={<WebLink href={artistUrls.discogs(discogs_id)} />}>Discogs</Tag>
            )}
            {musicbrainz_id && (
              <Tag link={<WebLink href={artistUrls.musicbrainz(musicbrainz_id)} />}>MusicBrainz</Tag>
            )}
          </Row>
        </Stack>
      }
      actions={
        <>
          <Button icon={CloudDownload} link={<Link to="/artists/$id/pull" params={{ id: String(artist.id) }} />}>
            Pull…
          </Button>
          {phone ? (
            <MoreMenu>
              <MenuItem icon={GitMerge} onSelect={onMerge}>
                Merge into another Artist…
              </MenuItem>
              <MenuItem icon={Trash2} danger onSelect={onDelete}>
                Delete Artist
              </MenuItem>
            </MoreMenu>
          ) : (
            <>
              <Button icon={GitMerge} aria-label="Merge into another Artist" onClick={onMerge}>
                Merge…
              </Button>
              <Button variant="danger-subtle" icon={Trash2} aria-label="Delete Artist" onClick={onDelete}>
                Delete
              </Button>
            </>
          )}
        </>
      }
    />
  );
}

function DeleteConfirm({
  artist,
  open,
  onOpenChange,
}: {
  artist: Artist;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const navigate = useNavigate();
  const remove = useMutation({
    ...deleteArtistMutation(),
    onSuccess: () => {
      toast.success(`${artist.name.display.value} deleted`);
      // There's nothing left to ask about.
      void navigate({ to: "/browse", ignoreBlocker: true });
    },
  });
  return (
    <Confirm
      open={open}
      onOpenChange={(next) => {
        if (!next) remove.reset();
        onOpenChange(next);
      }}
      title={`Delete ${artist.name.display.value}?`}
      description="An Artist that any Release or Track credits can't be deleted: change those credits first."
      action="Delete Artist"
      cancel="Cancel"
      danger
      busy={remove.isPending}
      notice={remove.error && <Notice tone="danger">{errorMessage(remove.error)}</Notice>}
      onConfirm={() => remove.mutate({ path: { id: artist.id } })}
    />
  );
}
