// Locations: the tree of places Copies are kept, shared by every Collection.
// The tree is on the left and the Location picked in it (`?location=<id>`)
// on the right: Edit, Move, Delete (when empty), its notes, and its Copies with a picks bar to move them. Under 1024px each is a page of
// its own, and a Location's lists the Locations inside it.

import { useQuery } from "@tanstack/react-query";
import { createFileRoute, Link, useNavigate } from "@tanstack/react-router";
import {
  Button,
  Card,
  EmptyState,
  LinkTab,
  LinkTabs,
  ListPage,
  LongText,
  MenuItem,
  MoreMenu,
  NarrowPage,
  Notice,
  ObjectHeader,
  PickerLayout,
  RetryButton,
  Skeleton,
  Stack,
  SummaryLink,
  Text,
  TreeLevel,
  useIsPhone,
  useIsNarrow,
} from "kumimono";
import { MapPin, Pencil, Plus, Trash2 } from "lucide-react";
import { useState } from "react";

import type { Location } from "@/client";
import { copySummaryOptions } from "@/client/@tanstack/react-query.gen";
import { loadError } from "@/components/browse/list-parts";
import { searchText } from "@/components/browse/search";
import { ObjectHistory } from "@/components/history/object-history";
import {
  DeleteLocationDialog,
  EditLocationDialog,
  MoveLocationButton,
  NewLocationDialog,
  useMoveLocation,
} from "@/components/locations/actions";
import { useCollectionCounts } from "@/components/locations/by-collection";
import { LocationCopies } from "@/components/locations/copies";
import { ancestorsOf, locationItems, LocationTree } from "@/components/locations/tree";
import { PageCrumbs, PagePrimary, usePageName } from "@/components/shell/page-slots";
import { SummaryLine } from "@/components/shell/summary-line";
import { pathText, useLocations } from "@/lib/catalogue";
import { formatNumber } from "@/lib/format";
import { useScope } from "@/lib/scope";

type LocationsSearch = {
  location?: number;
  tab?: "history";
  /** What the Location's Copies are filtered by; another Location starts without (#1228). */
  q?: string;
};

export const Route = createFileRoute("/_app/locations")({
  staticData: { title: "Locations" },
  validateSearch: (raw: Record<string, unknown>): LocationsSearch => {
    const id = Number(raw.location);
    if (!Number.isSafeInteger(id) || id <= 0) return {};
    const search: LocationsSearch = { location: id };
    if (raw.tab === "history") search.tab = "history";
    const q = searchText(raw.q);
    if (q) search.q = q;
    return search;
  },
  component: Page,
});

function Page() {
  const search = Route.useSearch();
  const narrow = useIsNarrow();
  const navigate = useNavigate({ from: Route.fullPath });
  const locations = useLocations();
  const move = useMoveLocation();
  const [making, setMaking] = useState(false);
  const list = locations.data ?? [];
  const selected = search.location == null ? undefined : locations.byId.get(search.location);
  // Where the tree and a Location are each a page, Back goes to the one before.
  const select = (id: number) =>
    void navigate({ search: (prev) => ({ ...prev, location: id, tab: undefined, q: undefined }), replace: !narrow });

  let body;
  if (locations.isPending) {
    body = (
      <PickerLayout
        label="Locations"
        picker={
          <Card>
            <Skeleton width="2/3" />
            <Skeleton width="1/2" />
            <Skeleton width="3/4" />
            <Skeleton width="1/2" />
          </Card>
        }
      />
    );
  } else if (locations.isError) {
    const error = loadError("the Locations", locations.error, () => void locations.refetch());
    body = (
      <Notice tone="danger" title={error.title} actions={<RetryButton onClick={error.onRetry} />}>
        {error.description}
      </Notice>
    );
  } else if (list.length === 0) {
    body = (
      <EmptyState
        icon={MapPin}
        title="No Locations yet"
        actions={
          <Button icon={Plus} onClick={() => setMaking(true)}>
            New Location
          </Button>
        }
      >
        Make the rooms, shelves and boxes your Copies are kept in, then move Copies into them.
      </EmptyState>
    );
  } else {
    body = (
      <PickerLayout
        label="Locations"
        picker={
          <LocationTree
            locations={list}
            selected={selected?.id}
            onSelect={select}
            onMove={(id, parentId) => {
              const location = locations.byId.get(id);
              if (location) move(location, parentId);
            }}
          />
        }
        placeholder={
          <EmptyState icon={MapPin} title={search.location == null ? "Pick a Location" : "No such Location"}>
            {search.location == null
              ? "Pick one in the tree to see its Copies and change it."
              : "It may have been deleted. Pick another in the tree."}
          </EmptyState>
        }
      >
        {selected && (
          <LocationPage location={selected} byId={locations.byId} list={list} onSelect={select} tab={search.tab} q={search.q} />
        )}
      </PickerLayout>
    );
  }

  return (
    <ListPage>
      <PagePrimary label="New Location" icon={Plus} onClick={() => setMaking(true)} />
      <Summary />
      {body}
      <NewLocationDialog
        open={making}
        onOpenChange={setMaking}
        parentId={selected?.id ?? null}
        onMade={(made) => select(made.id)}
      />
    </ListPage>
  );
}

/** "Shared by every Collection · 1,226 Copies placed · 58 without a Location". */
function Summary() {
  const { scope } = useScope();
  const summary = useQuery(copySummaryOptions({ query: scope === "all" ? {} : { collection_id: [scope] } }));
  if (!summary.data) return null;
  const placed = summary.data.total - summary.data.without_location;
  return (
    <SummaryLine
      items={[
        "Shared by every Collection",
        `${formatNumber(placed)} ${placed === 1 ? "Copy" : "Copies"} placed`,
        summary.data.without_location > 0 && (
          <SummaryLink link={<Link to="/browse" search={{ unplaced: true }} />}>
            {formatNumber(summary.data.without_location)} without a Location
          </SummaryLink>
        ),
      ]}
    />
  );
}

/** Empty: nothing inside it, as far as this User can see (the server has the last word). */
function isEmpty(location: Location, list: Location[]): boolean {
  return location.total_copy_count === 0 && !list.some((l) => l.parent_id === location.id);
}

const notEmpty = "Only an empty Location can be deleted";

/** The Location picked in the tree. */
function LocationPage({
  location,
  byId,
  list,
  onSelect,
  tab,
  q,
}: {
  location: Location;
  byId: Map<number, Location>;
  list: Location[];
  onSelect: (id: number) => void;
  tab: LocationsSearch["tab"];
  q: LocationsSearch["q"];
}) {
  const navigate = useNavigate({ from: Route.fullPath });
  const phone = useIsPhone();
  const [editing, setEditing] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const parents = ancestorsOf(location, byId);
  const empty = isEmpty(location, list);
  usePageName(location.name);
  const counts = useCollectionCounts(location);
  return (
    <>
      <Way location={location} parents={parents} />
      <ObjectHeader
        eyebrow="Location"
        title={location.name}
        summary={[
          // A phone's way up, in the header, names only the nearest.
          phone && parents.length > 1 && pathText(parents[parents.length - 1]),
          location.total_copy_count === 1 ? "1 Copy" : `${formatNumber(location.total_copy_count)} Copies`,
          location.copy_count !== location.total_copy_count && `${formatNumber(location.copy_count)} directly in it`,
          ...counts,
        ]}
        actions={
          <>
            <Button icon={Pencil} onClick={() => setEditing(true)}>
              Edit
            </Button>
            <MoveLocationButton location={location} />
            {phone ? (
              <MoreMenu label="Location actions">
                <MenuItem
                  icon={Trash2}
                  danger
                  disabled={!empty}
                  detail={empty ? undefined : notEmpty}
                  onSelect={() => setDeleting(true)}
                >
                  Delete Location
                </MenuItem>
              </MoreMenu>
            ) : (
              <Button
                variant="danger-subtle"
                icon={Trash2}
                aria-label="Delete Location"
                disabledReason={empty ? undefined : notEmpty}
                onClick={() => setDeleting(true)}
              >
                Delete
              </Button>
            )}
          </>
        }
      />
      {location.notes && <LongText>{location.notes}</LongText>}
      <TreeLevel
        label="Inside it"
        items={locationItems(list)}
        picked={String(location.id)}
        onPickedChange={(id) => onSelect(Number(id))}
      />
      {/* Tabs (#541), so the Copies keep the height they had. */}
      <LinkTabs label={location.name}>
        <LinkTab
          count={location.total_copy_count}
          link={
            <Link
              from={Route.fullPath}
              search={(prev) => ({ ...prev, tab: undefined })}
              activeOptions={{ includeSearch: true, exact: true }}
              replace
            />
          }
        >
          Copies
        </LinkTab>
        <LinkTab
          link={
            <Link
              from={Route.fullPath}
              search={(prev) => ({ ...prev, tab: "history" as const })}
              activeOptions={{ includeSearch: true, exact: true }}
              replace
            />
          }
        >
          History
        </LinkTab>
      </LinkTabs>
      {tab === "history" ? (
        <NarrowPage>
          <Stack gap="related">
            <ObjectHistory object="location" id={location.id} name={location.name} />
            <Text size="small" muted>
              Copies moving in or out are changes to those Copies, in their own History.
            </Text>
          </Stack>
        </NarrowPage>
      ) : (
        <LocationCopies
          location={location}
          q={q}
          onSearch={(to) => void navigate({ search: (prev) => ({ ...prev, q: to }), replace: true })}
        />
      )}
      <EditLocationDialog location={location} open={editing} onOpenChange={setEditing} />
      <DeleteLocationDialog location={location} open={deleting} onOpenChange={setDeleting} />
    </>
  );
}

/** The Locations it's in, each a link, in the header. */
function Way({ location, parents }: { location: Location; parents: Location[] }) {
  const steps = [
    { label: "Locations", id: undefined as number | undefined },
    ...parents.map((p) => ({ label: p.name, id: p.id as number | undefined })),
  ].map(({ label, id }) => ({
    label,
    link: <Link from={Route.fullPath} search={(prev) => ({ ...prev, location: id, tab: undefined, q: undefined })} />,
  }));
  return <PageCrumbs crumbs={[...steps, { label: location.name }]} />;
}
