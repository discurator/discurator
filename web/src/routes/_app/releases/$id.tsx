// The Release page ("Release · overview, editing Details", "Release ·
// phone"): the Release's cover, title and facts, then its tabs. Overview
// has its sections in two equal columns, each edited on its own (one at a
// time); Files has the Holdings and Rips; Sources has the links to
// MusicBrainz and Discogs and what was fetched from them; History has its
// changes. Pulling from a source is a page of its own.

import { useMutation, useQuery } from "@tanstack/react-query";
import { createFileRoute, Link, useBlocker, useLocation, useNavigate } from "@tanstack/react-router";
import {
  Badge,
  Button,
  Code,
  Confirm,
  DetailColumns,
  DetailPage,
  DiscardConfirm,
  EditCards,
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
import type { EditingCard } from "kumimono";
import { CloudDownload, Disc3, LibraryBig, Plus, SearchX, Trash2, TriangleAlert } from "lucide-react";
import { Fragment, useEffect, useState } from "react";

import type { MetadataSource, Release } from "@/client";
import { deleteReleaseMutation, getReleaseOptions } from "@/client/@tanstack/react-query.gen";
import { countAdded } from "@/components/add/session";
import { VerdictBadge } from "@/components/catalogue/verdicts";
import { ObjectHistory } from "@/components/history/object-history";
import { AddCopyDialog, bestRipState, CopiesSection, useReleaseCopies } from "@/components/release/copies";
import { countryName } from "@/components/release/countries";
import { CreditLine, CreditSection } from "@/components/release/credit";
import { DetailsSection, NotesSection } from "@/components/release/details";
import { FilesTab, outOfDate } from "@/components/release/files";
import { useReleaseHoldings } from "@/components/release/holdings";
import { ImagesSection } from "@/components/release/images";
import { sourceNames, sourceUrl } from "@/components/release/pull";
import { SourcesTab } from "@/components/release/sources";
import { TracklistSection } from "@/components/release/tracklist";
import { usePageName } from "@/components/shell/page-slots";
import { errorMessage } from "@/lib/format";

type Tab = "overview" | "files" | "sources" | "history";
/** `edit`: the Details are edited from the start, at what it comes with. */
type Search = { tab?: Tab; edit?: "comes-with"; /** The Holding whose Sheet is open over Files. */ holding?: number };
const isTab = (v: unknown): v is Tab => v === "overview" || v === "files" || v === "sources" || v === "history";

export const Route = createFileRoute("/_app/releases/$id")({
  staticData: { title: "Release", parent: { title: "Releases", to: "/releases" } },
  params: {
    parse: ({ id }) => ({ id: Number(id) }),
    stringify: ({ id }) => ({ id: String(id) }),
  },
  validateSearch: (search: Record<string, unknown>): Search => {
    const holding = Number(search.holding);
    if (search.tab === "files" && Number.isSafeInteger(holding) && holding > 0) return { tab: "files", holding };
    if (isTab(search.tab) && search.tab !== "overview") return { tab: search.tab };
    return search.edit === "comes-with" ? { edit: search.edit } : {};
  },
  loader: ({ context, params }) => {
    if (Number.isSafeInteger(params.id) && params.id > 0) {
      // Start loading; the page shows its own states.
      void context.queryClient.prefetchQuery(getReleaseOptions({ path: { id: params.id } }));
    }
  },
  component: Page,
});

function Page() {
  const { id } = Route.useParams();
  const valid = Number.isSafeInteger(id) && id > 0;
  const release = useQuery({ ...getReleaseOptions({ path: { id } }), enabled: valid });
  usePageName(release.data?.title.display.value);

  return <DetailPage>{content()}</DetailPage>;

  function content() {
    if (!valid || (release.isError && isNotFound(release.error))) return <Missing />;
    if (release.isError) {
      return (
        <Notice
          tone="danger"
          title="Couldn't load the Release"
          actions={<RetryButton onClick={() => void release.refetch()} />}
        >
          {errorMessage(release.error)}
        </Notice>
      );
    }
    if (release.isPending) return <ObjectHeaderSkeleton media />;
    return <ReleasePage key={id} release={release.data} />;
  }
}

function isNotFound(error: unknown): boolean {
  return !!error && typeof error === "object" && "code" in error && error.code === "not_found";
}

function Missing() {
  return (
    <EmptyState
      icon={SearchX}
      title="No such Release"
      actions={<Button icon={LibraryBig} link={<Link to="/browse" />}>Go to Browse</Button>}
    >
      It may have been deleted. Browse lists every Release you have a Copy of.
    </EmptyState>
  );
}

function ReleasePage({ release }: { release: Release }) {
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  // A Release just entered by hand opens with Add Copy, going where Add's
  // Copies go (#1017). The entry then forgets it, so neither Back nor a
  // reload opens it again.
  const asked = useLocation({ select: (location) => location.state.addCopy });
  const [target, setTarget] = useState(asked);
  const [adding, setAdding] = useState(asked !== undefined);
  useEffect(() => {
    if (!asked) return;
    void navigate({
      search: (prev) => prev,
      state: (prev) => ({ ...prev, addCopy: undefined }),
      replace: true,
      ignoreBlocker: true,
    });
  }, [asked, navigate]);
  const [deleting, setDeleting] = useState(false);
  const [editing, setEditing] = useState<EditingCard | null>(null);
  const tab = search.tab ?? "overview";
  const stale = outOfDate(useReleaseHoldings(release).data).length;
  const dirty = editing?.dirty ?? false;

  // Leaving the page or the tab with changes asks, and so does closing the
  // browser tab. A Copy's Sheet opens over the page, so it doesn't.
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
    to: "/releases/$id",
    params: { id: release.id },
    replace: true,
    activeOptions: { explicitUndefined: true },
  } as const;

  // Pull is a page of its own, of both sources (#874).
  const pull = () => void navigate({ to: "/releases/$id/pull", params: { id: String(release.id) } });
  const add = () => setAdding(true);

  return (
    <EditCards back={release.title.display.value} onEditingChange={setEditing}>
      <ReleaseHeader release={release} onAdd={add} onDelete={() => setDeleting(true)} />
      <LinkTabs label="Release">
        <LinkTab link={<Link {...tabLink} search={{ tab: undefined }} />}>Overview</LinkTab>
        <LinkTab
          link={<Link {...tabLink} search={{ tab: "files" }} />}
          count={stale || undefined}
          countTone="warning"
          countLabel="out of date"
        >
          Files
        </LinkTab>
        <LinkTab link={<Link {...tabLink} search={{ tab: "sources" }} />}>Sources</LinkTab>
        <LinkTab link={<Link {...tabLink} search={{ tab: "history" }} />}>History</LinkTab>
      </LinkTabs>
      {tab === "overview" ? (
        <Overview release={release} onAddCopy={add} edit={search.edit} />
      ) : tab === "files" ? (
        <FilesTab release={release} open={search.holding} />
      ) : tab === "sources" ? (
        <SourcesTab release={release} onPull={pull} />
      ) : (
        <NarrowPage>
          <ObjectHistory
            object="release"
            id={release.id}
            name={release.title.display.value}
            media={release.media}
          />
        </NarrowPage>
      )}
      <AddCopyDialog
        release={release}
        open={adding}
        onOpenChange={(open) => {
          setAdding(open);
          if (!open) setTarget(undefined);
        }}
        target={target}
        onAdded={target && (() => countAdded(release.title.display.value))}
      />
      <DeleteConfirm release={release} open={deleting} onOpenChange={setDeleting} />
      <DiscardConfirm
        open={leaving.status === "blocked"}
        name={editing?.title}
        onKeepEditing={() => leaving.reset?.()}
        onDiscard={() => leaving.proceed?.()}
      />
    </EditCards>
  );
}

function Overview({
  release,
  onAddCopy,
  edit,
}: {
  release: Release;
  onAddCopy: () => void;
  edit: Search["edit"];
}) {
  const phone = useIsPhone();
  const copies = <CopiesSection release={release} onAdd={onAddCopy} />;
  const tracklist = <TracklistSection release={release} />;
  const details = <DetailsSection release={release} editComesWith={edit === "comes-with"} />;
  const credit = <CreditSection release={release} />;
  const images = <ImagesSection release={release} />;
  const notes = <NotesSection release={release} />;
  if (phone) {
    return (
      <Stack>
        {copies}
        {tracklist}
        {details}
        {credit}
        {images}
        {notes}
      </Stack>
    );
  }
  return (
    <DetailColumns
      start={
        <Stack>
          {details}
          {tracklist}
        </Stack>
      }
      end={
        <Stack>
          {copies}
          {credit}
          {images}
          {notes}
        </Stack>
      }
    />
  );
}

const linkHint = "Link it on the Sources tab first";

function ReleaseHeader({
  release,
  onAdd,
  onDelete,
}: {
  release: Release;
  onAdd: () => void;
  onDelete: () => void;
}) {
  const phone = useIsPhone();
  const copies = useReleaseCopies(release);
  const best = bestRipState(copies.data);
  const holdings = useReleaseHoldings(release).data ?? [];
  const { title, artist_credit: credit } = release;
  const linked = !!release.musicbrainz_id || release.discogs_id != null;
  const facts = (
    phone
      ? [release.date?.slice(0, 4), release.label]
      : [
          release.date,
          release.label,
          release.catalogue_number && <Code>{release.catalogue_number}</Code>,
          countryName(release.country),
          release.barcode && <Code>{release.barcode}</Code>,
          release.genre,
        ]
  ).filter(Boolean);
  return (
    <ObjectHeader
      eyebrow="Release"
      title={title.display.value}
      media={{
        src: release.front_image?.thumbnails.large,
        alt: `Cover of ${title.display.value}`,
        placeholder: Disc3,
      }}
      badges={
        // In place of `summary`, which keeps each of its parts on one line,
        // and cuts a long credit off on phones.
        <Stack gap="related">
          <Text>
            <CreditLine credit={credit} />
            {credit.display !== credit.original && ` (${credit.original})`}
          </Text>
          {(title.display.tag || facts.length > 0) && (
            <Text size="small" muted>
              {[title.display.tag && title.original, ...facts].filter(Boolean).map((fact, i) => (
                <Fragment key={i}>
                  {i > 0 && " · "}
                  {fact}
                </Fragment>
              ))}
            </Text>
          )}
          <Row>
            {copies.data && copies.data.length > 0 && (
              <Badge>
                {copies.data.length} {copies.data.length === 1 ? "Copy" : "Copies"}
              </Badge>
            )}
            {best && best !== "not_ripped" && (
              <VerdictBadge verdict={best} />
            )}
            {holdings.length > 0 && (
              <Badge>
                {holdings.length} {holdings.length === 1 ? "Holding" : "Holdings"}
              </Badge>
            )}
            {outOfDate(holdings).length > 0 && (
              <Badge tone="warning" icon={TriangleAlert}>
                Paths out of date
              </Badge>
            )}
            {release.discogs_id != null && <SourceTag source="discogs" id={String(release.discogs_id)} />}
            {release.musicbrainz_id && <SourceTag source="musicbrainz" id={release.musicbrainz_id} />}
          </Row>
        </Stack>
      }
      actions={
        <>
          <Button
            icon={CloudDownload}
            title={linked ? undefined : linkHint}
            link={<Link to="/releases/$id/pull" params={{ id: String(release.id) }} />}
          >
            Pull…
          </Button>
          <Button icon={Plus} onClick={onAdd}>
            Add Copy
          </Button>
          {phone ? (
            <MoreMenu>
              <MenuItem icon={Trash2} danger onSelect={onDelete}>
                Delete Release
              </MenuItem>
            </MoreMenu>
          ) : (
            <Button variant="danger-subtle" icon={Trash2} aria-label="Delete Release" onClick={onDelete}>
              Delete
            </Button>
          )}
        </>
      }
    />
  );
}

function SourceTag({ source, id }: { source: MetadataSource; id: string }) {
  return <Tag link={<WebLink href={sourceUrl(source, id)} />}>{sourceNames[source]}</Tag>;
}

function DeleteConfirm({
  release,
  open,
  onOpenChange,
}: {
  release: Release;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const navigate = useNavigate();
  const remove = useMutation({
    ...deleteReleaseMutation(),
    onSuccess: () => {
      toast.success(`${release.title.display.value} deleted`);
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
      title={`Delete ${release.title.display.value}?`}
      description="Its Media, Tracks, images and Snapshots go with it. The History can bring it back, but not its images and Snapshots. A Release that still has Copies can't be deleted: delete or move those first."
      action="Delete Release"
      cancel="Cancel"
      danger
      busy={remove.isPending}
      notice={remove.error && <Notice tone="danger">{errorMessage(remove.error)}</Notice>}
      onConfirm={() => remove.mutate({ path: { id: release.id } })}
    />
  );
}
