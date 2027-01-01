// A Collection: its tabs (Settings, Discogs, Conflicts, Suggested Copies),
// as in "Collection · Discogs link and sync", "Collection · resolve Discogs
// conflicts" and "Collection · first import from Discogs". There is no
// separate Discogs page.

import { useQuery } from "@tanstack/react-query";
import { createFileRoute, Link, useNavigate } from "@tanstack/react-router";
import {
  Button,
  DetailPage,
  EmptyState,
  LinkTab,
  LinkTabs,
  NarrowPage,
  Notice,
  ObjectHeader,
  ObjectHeaderSkeleton,
  RetryButton,
  Stack,
  Text,
} from "kumimono";
import { Layers, SearchX } from "lucide-react";

import type { Collection } from "@/client";
import { getCollectionOptions, getDiscogsImportOptions } from "@/client/@tanstack/react-query.gen";
import { loadError } from "@/components/browse/list-parts";
import { CollectionActions } from "@/components/collections/actions";
import { ConflictsTab } from "@/components/collections/conflicts-tab";
import { DiscogsTab } from "@/components/collections/discogs-tab";
import { useNeedsALook } from "@/components/collections/needs-a-look";
import { useIsSaving } from "@/components/collections/owner";
import { SettingsTab } from "@/components/collections/settings-tab";
import { SuggestedTab } from "@/components/collections/suggested-tab";
import { ObjectHistory } from "@/components/history/object-history";
import { usePageName } from "@/components/shell/page-slots";
import { canEdit } from "@/lib/catalogue";
import { errorCode, formatNumber } from "@/lib/format";
import { useUserNames } from "@/lib/user-names";

const tabs = ["settings", "discogs", "conflicts", "suggested", "history"] as const;
export type CollectionTab = (typeof tabs)[number];
const isTab = (v: unknown): v is CollectionTab => tabs.includes(v as CollectionTab);

export const Route = createFileRoute("/_app/collections/$id")({
  staticData: { title: "Collection", parent: { title: "Collections", to: "/collections" } },
  params: {
    parse: ({ id }) => ({ id: Number(id) }),
    stringify: ({ id }) => ({ id: String(id) }),
  },
  validateSearch: (search: Record<string, unknown>): { tab?: CollectionTab } =>
    isTab(search.tab) && search.tab !== "settings" ? { tab: search.tab } : {},
  component: Page,
});

function Page() {
  const { id } = Route.useParams();
  const { tab: asked = "settings" } = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const valid = Number.isSafeInteger(id) && id > 0;
  const collection = useQuery({ ...getCollectionOptions({ path: { id } }), enabled: valid });
  const linked = !!collection.data?.discogs_username;
  const discogsImport = useQuery({ ...getDiscogsImportOptions({ path: { id } }), enabled: valid && linked });
  usePageName(collection.data?.name);
  const { nameOf } = useUserNames();
  const saving = useIsSaving(id);

  const gone = collection.isError && errorCode(collection.error) === "not_found";
  // Giving it away can take it from its old owner's sight, and the live
  // event says so before the save has answered and led to the list.
  if (gone && saving) {
    return (
      <DetailPage>
        <ObjectHeaderSkeleton />
      </DetailPage>
    );
  }
  if (!valid || gone) {
    return (
      <DetailPage>
        <EmptyState
          icon={SearchX}
          title="No such Collection"
          actions={<Button icon={Layers} link={<Link to="/collections" />}>Go to Collections</Button>}
        >
          It may have been deleted.
        </EmptyState>
      </DetailPage>
    );
  }
  if (collection.isError) {
    const error = loadError("the Collection", collection.error, () => void collection.refetch());
    return (
      <DetailPage>
        <Notice tone="danger" title={error.title} actions={<RetryButton onClick={error.onRetry} />}>
          {error.description}
        </Notice>
      </DetailPage>
    );
  }
  if (collection.isPending) {
    return (
      <DetailPage>
        <ObjectHeaderSkeleton />
      </DetailPage>
    );
  }

  const data = collection.data;
  // One shared with the User to view only shows its settings and its
  // Discogs link, with nothing to change (#83).
  const editable = canEdit(data);
  const tab = editable || (asked !== "conflicts" && asked !== "suggested") ? asked : "settings";
  const conflicts = discogsImport.data?.conflicts ?? 0;
  const suggested = discogsImport.data?.suggestions.pending ?? 0;
  const go = (next: CollectionTab) =>
    void navigate({ search: (prev) => ({ ...prev, tab: next === "settings" ? undefined : next }), replace: true });

  return (
    <DetailPage>
      <ObjectHeader
        eyebrow="Collection"
        title={data.name}
        summary={[
          `${formatNumber(data.copy_count)} ${data.copy_count === 1 ? "Copy" : "Copies"}`,
          `owner ${nameOf(data.owner)}`,
        ]}
        actions={<CollectionActions collection={data} />}
      />
      {!editable && (
        <Notice icon="lock" role="note" data-testid="collection-read-only">
          You can view {data.name} and its Copies, but not edit them: {nameOf(data.owner)} shares it with you to view. Ask
          them, or an Administrator, if you need to edit something.
        </Notice>
      )}
      <LinkTabs label={data.name}>
        <LinkTab link={<Link from={Route.fullPath} search={(prev) => ({ ...prev, tab: undefined })} activeOptions={exactly} replace />}>
          Settings
        </LinkTab>
        <DiscogsLinkTab collection={data} />
        {editable && (
          <LinkTab
            count={conflicts || undefined}
            countTone="warning"
            link={<Link from={Route.fullPath} search={(prev) => ({ ...prev, tab: "conflicts" })} activeOptions={exactly} replace />}
          >
            Conflicts
          </LinkTab>
        )}
        {editable && (
          <LinkTab
            count={suggested || undefined}
            link={<Link from={Route.fullPath} search={(prev) => ({ ...prev, tab: "suggested" })} activeOptions={exactly} replace />}
          >
            Suggested Copies
          </LinkTab>
        )}
        <LinkTab link={<Link from={Route.fullPath} search={(prev) => ({ ...prev, tab: "history" })} activeOptions={exactly} replace />}>
          History
        </LinkTab>
      </LinkTabs>
      {tab === "settings" && <SettingsTab collection={data} />}
      {/* Read-only, it shows its facts with no actions (#416). */}
      {tab === "discogs" && <DiscogsTab collection={data} onTab={go} />}
      {tab === "conflicts" && <ConflictsTab collection={data} onTab={go} />}
      {tab === "suggested" && <SuggestedTab collection={data} onTab={go} />}
      {tab === "history" && (
        <NarrowPage>
          <Stack gap="related">
            <ObjectHistory object="collection" id={data.id} name={data.name} />
            <Text size="small" muted>
              The Collection's own changes: its name, Sharing, Discogs link and what it imports. Its Copies' changes are
              in each Copy's History, and in Recent Changes.
            </Text>
          </Stack>
        </NarrowPage>
      )}
    </DetailPage>
  );
}

/** A tab is the one shown only while the URL's search is its own. */
const exactly = { exact: true, includeSearch: true };

/** "Discogs", with how many of its pushes need a look. */
function DiscogsLinkTab({ collection }: { collection: Collection }) {
  const { failedTotal, problemsTotal } = useNeedsALook(collection);
  const count = failedTotal + problemsTotal;
  return (
    <LinkTab
      count={count || undefined}
      countTone="warning"
      countLabel="need a look"
      link={<Link from={Route.fullPath} search={(prev) => ({ ...prev, tab: "discogs" })} activeOptions={exactly} replace />}
    >
      Discogs
    </LinkTab>
  );
}
