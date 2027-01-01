// A Collection's Discogs tab ("Collection · Discogs link and sync"): the
// account, what it imports (`import-filter.tsx`, #359), its fields and what
// its own condition options mean (`condition-options.tsx`, #208), how pushing and pulling stand, and the
// pushes that need a look (`needs-a-look.tsx`, #233). A Collection the User
// may only see shows all of it as facts, with no actions (#416).

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Badge,
  Button,
  Card,
  Confirm,
  DetailColumns,
  EditCards,
  type EditingCard,
  EmptyState,
  Fact,
  Facts,
  Notice,
  ProgressBar,
  RetryButton,
  Row,
  Skeleton,
  Stack,
  Strong,
  Text,
  TextButton,
  Time,
  toast,
} from "kumimono";
import { CircleCheck, CircleUser, CloudDownload, Link2, RefreshCw, TableProperties } from "lucide-react";
import { useState } from "react";

import type { Collection, DiscogsField, DiscogsImport } from "@/client";
import {
  copySummaryOptions,
  getDiscogsImportOptions,
  getDiscogsLinkOptions,
  listDiscogsFieldsOptions,
  listDiscogsFoldersOptions,
  listDiscogsPushesOptions,
  pullFromDiscogsMutation,
  refreshDiscogsLinkMutation,
  unlinkDiscogsMutation,
} from "@/client/@tanstack/react-query.gen";
import type { CollectionTab } from "@/routes/_app/collections/$id";
import { LeaveGuard } from "@/components/leave-guard";
import { canEdit } from "@/lib/catalogue";
import { PUSHES_OFF, useDiscogsPushes } from "@/lib/discogs-push";
import { day, errorMessage, formatNumber, sentence } from "@/lib/format";
import { useUserNames } from "@/lib/user-names";

import { ConditionOptionsCard } from "./condition-options";
import { FolderMappingsCard } from "./folder-mappings";
import { ImportFilterCard } from "./import-filter";
import { LinkDiscogsDialog } from "./link-dialog";
import { NeedsALookCard, scrollToCard, useNeedsALook } from "./needs-a-look";

export function DiscogsTab({ collection, onTab }: { collection: Collection; onTab: (tab: CollectionTab) => void }) {
  const [linking, setLinking] = useState(false);
  const editable = canEdit(collection);
  const pushes = useDiscogsPushes();
  // What's being edited on the tab: one card at a time.
  const [editing, setEditing] = useState<EditingCard | null>(null);
  // Digital Copies (#498) are never sent: say so where there are any.
  const digital = useQuery({
    ...copySummaryOptions({ query: { collection_id: [collection.id] } }),
    enabled: !!collection.discogs_username,
  }).data?.digital;
  const dialog = (
    <LinkDiscogsDialog
      collection={collection}
      open={linking}
      onOpenChange={setLinking}
      onImported={() => onTab("suggested")}
    />
  );
  if (!collection.discogs_username) {
    return (
      <>
        <EmptyState
          icon={Link2}
          title="Not linked to Discogs"
          actions={
            editable ? (
              <Button variant="primary" icon={Link2} onClick={() => setLinking(true)}>
                Link to Discogs
              </Button>
            ) : undefined
          }
        >
          {editable
            ? `Link ${collection.name} to a Discogs account to import its collection, keep Conditions and notes in step, and see what changed on either side.`
            : `${collection.name} isn't linked to a Discogs account.`}
        </EmptyState>
        {dialog}
      </>
    );
  }
  return (
    <EditCards back={collection.name} onEditingChange={setEditing}>
      <LeaveGuard dirty={editing?.dirty ?? false} name={editing?.title} />
      {!pushes && (
        <Notice tone="warning" data-testid="discogs-pushes-off">
          {PUSHES_OFF}
        </Notice>
      )}
      {!!digital && (
        <Text size="small" muted>
          {digital === 1 ? "1 Digital Copy" : `${formatNumber(digital)} Digital Copies`} in {collection.name}{" "}
          {digital === 1 ? "isn't" : "aren't"} sent to Discogs.
        </Text>
      )}
      <DetailColumns
        start={
          <Stack>
            <AccountCard collection={collection} editable={editable} onReplace={() => setLinking(true)} />
            <ImportFilterCard collection={collection} />
            <FieldsCard collection={collection} />
            <ConditionOptionsCard collection={collection} />
          </Stack>
        }
        end={
          <Stack>
            <SyncCard collection={collection} editable={editable} onTab={onTab} />
            <NeedsALookCard collection={collection} />
            <FolderMappingsCard collection={collection} />
          </Stack>
        }
      />
      {dialog}
    </EditCards>
  );
}

function AccountCard({
  collection,
  editable,
  onReplace,
}: {
  collection: Collection;
  editable: boolean;
  onReplace: () => void;
}) {
  const id = collection.id;
  const { nameOf } = useUserNames();
  const link = useQuery(getDiscogsLinkOptions({ path: { id } }));
  const folders = useQuery(listDiscogsFoldersOptions({ path: { id } }));
  const discogsImport = useQuery(getDiscogsImportOptions({ path: { id } }));
  const queryClient = useQueryClient();
  const [unlinking, setUnlinking] = useState(false);
  const refresh = useMutation({
    ...refreshDiscogsLinkMutation(),
    onSuccess: () => {
      void queryClient.invalidateQueries();
      toast.success("Folders and fields fetched again");
    },
    onError: (error) => toast.danger(errorMessage(error)),
  });
  const unlink = useMutation({
    ...unlinkDiscogsMutation(),
    onSuccess: () => {
      void queryClient.invalidateQueries();
      toast.success(`${collection.name} is no longer linked to Discogs`);
      setUnlinking(false);
    },
  });
  const account = link.data?.account;
  const folderList = (folders.data?.folders ?? []).filter((f) => f.id !== 0);
  const items = discogsImport.data?.items_total;
  return (
    <Card
      icon={CircleUser}
      title="Discogs account"
      badges={
        account && account.via !== "connection_gone" ? (
          <Badge tone="success" icon={CircleCheck}>
            Verified <Time value={account.verified_at} display="relative" />
          </Badge>
        ) : undefined
      }
    >
      {link.isError ? (
        <Text tone="danger">{errorMessage(link.error)}</Text>
      ) : (
        <>
          {account?.via === "connection_gone" && (
            <Notice tone="warning" data-testid="connection-gone">
              The Discogs account it was linked through was disconnected.
              {editable && " Link it again to use Discogs."}
            </Notice>
          )}
          <Facts>
            <Fact label="Username">{collection.discogs_username}</Fact>
            <Fact label="Linked">{account ? day(account.linked_at) : "…"}</Fact>
            {account && (
              <Fact label="Through">
                {account.via === "token"
                  ? "A personal access token"
                  : account.connection_user
                    ? `${nameOf(account.connection_user)}'s Discogs connection`
                    : "A Discogs connection, now gone"}
              </Fact>
            )}
            <Fact label="Folders">{folders.data ? folderList.map((f) => f.name).join(", ") || "None" : "…"}</Fact>
            <Fact label="Collection on Discogs">
              {items == null ? "Not read yet" : `${formatNumber(items)} ${items === 1 ? "item" : "items"}`}
            </Fact>
          </Facts>
        </>
      )}
      {editable && (
        <Row>
          <Button icon="retry" busy={refresh.isPending} onClick={() => refresh.mutate({ path: { id } })}>
            Refresh
          </Button>
          <Button icon="retry" onClick={onReplace}>Link again</Button>
          <Button variant="danger-subtle" icon="unbind" onClick={() => setUnlinking(true)}>Unlink</Button>
        </Row>
      )}
      <Confirm
        actionIcon="unbind"
        open={unlinking}
        onOpenChange={(open) => {
          setUnlinking(open);
          if (!open) unlink.reset();
        }}
        title={`Unlink ${collection.name} from Discogs?`}
        description="Nothing changes on Discogs, and the Copies stay. Its Suggested Copies and Discogs conflicts are dropped, and saves are no longer pushed. The History can't undo this, but you can link it again."
        action="Unlink"
        cancel="Cancel"
        danger
        busy={unlink.isPending}
        notice={unlink.error ? <Notice tone="danger">{errorMessage(unlink.error)}</Notice> : undefined}
        onConfirm={() => unlink.mutate({ path: { id } })}
      />
    </Card>
  );
}

const roleNames: Record<string, string> = {
  media_condition: "Media Condition (worst Disc)",
  sleeve_condition: "Sleeve Condition",
  sleeve_type: "Sleeve type",
  notes: "Notes",
};

/** How many of a condition field's options the User hasn't mapped to a grade yet. */
function unmapped(field: DiscogsField): number {
  if (field.role !== "media_condition" && field.role !== "sleeve_condition") return 0;
  return field.options.filter((o) => o.condition == null).length;
}

function FieldsCard({ collection }: { collection: Collection }) {
  const fields = useQuery(listDiscogsFieldsOptions({ path: { id: collection.id } }));
  return (
    <Card icon={TableProperties} title="Fields" description="Discogs field → Discurator">
      {fields.isPending ? (
        <>
          <Skeleton width="2/3" />
          <Skeleton width="1/2" />
        </>
      ) : fields.isError ? (
        <Text tone="danger">{errorMessage(fields.error)}</Text>
      ) : (
        <Facts>
          {fields.data.fields.map((field) => {
            const left = unmapped(field);
            return (
              <Fact key={field.id} label={field.name}>
                <Text muted={!field.role}>{field.role ? roleNames[field.role] : "not kept"}</Text>
                {left > 0 && (
                  <Text size="small" tone="warning">
                    {left} {left === 1 ? "option isn't" : "options aren't"} mapped to a grade
                  </Text>
                )}
              </Fact>
            );
          })}
          <Fact label="Folder">Discogs folder</Fact>
        </Facts>
      )}
    </Card>
  );
}

/** When the next pull is: "in 50 minutes", or "soon" once it's due. */
function NextPull({ at }: { at: string }) {
  if (new Date(at).getTime() - Date.now() < 60_000) return "soon";
  return <Time value={at} display="relative" />;
}

/** "every hour", "every 15 minutes": the schedule, from the last run's end to the next. */
function every(run: DiscogsImport): string {
  const ended = run.finished_at ?? run.started_at;
  if (!run.next_pull_at || !ended) return "when asked";
  const minutes = Math.round((new Date(run.next_pull_at).getTime() - new Date(ended).getTime()) / 60000);
  if (minutes === 60) return "every hour";
  if (minutes % 60 === 0) return `every ${minutes / 60} hours`;
  return `every ${minutes} minutes`;
}

/** "3 changes applied, 2 Discogs conflicts, 1 new item suggested, 40 left out by the filter", or "No changes". */
export function pullSummary(run: DiscogsImport): string {
  const parts = [];
  if (run.copies_updated) {
    parts.push(`${run.copies_updated} ${run.copies_updated === 1 ? "change" : "changes"} applied`);
  }
  if (run.conflicts_found) {
    parts.push(`${run.conflicts_found} ${run.conflicts_found === 1 ? "Discogs conflict" : "Discogs conflicts"}`);
  }
  if (run.items_suggested) {
    parts.push(`${run.items_suggested} new ${run.items_suggested === 1 ? "item" : "items"} suggested`);
  }
  if (run.items_skipped) {
    parts.push(`${run.items_skipped} left out by the filter`);
  }
  return parts.length ? parts.join(", ") : "No changes";
}

function SyncCard({
  collection,
  editable,
  onTab,
}: {
  collection: Collection;
  editable: boolean;
  onTab: (tab: CollectionTab) => void;
}) {
  const id = collection.id;
  const discogsImport = useQuery(getDiscogsImportOptions({ path: { id } }));
  const needs = useNeedsALook(collection);
  const pushes = useDiscogsPushes();
  const pending = useQuery(listDiscogsPushesOptions({ path: { id }, query: { state: "pending", limit: 1 } }));
  const queryClient = useQueryClient();
  const pull = useMutation({
    ...pullFromDiscogsMutation(),
    onSuccess: () => void queryClient.invalidateQueries(),
    onError: (error) => toast.danger(errorMessage(error)),
  });
  const run = discogsImport.data;
  if (discogsImport.isError) {
    return (
      <Notice
        tone="danger"
        title="Couldn't load how syncing stands"
        actions={<RetryButton onClick={() => void discogsImport.refetch()} />}
      >
        {errorMessage(discogsImport.error)}
      </Notice>
    );
  }
  const failedCount = needs.failedTotal;
  const problemCount = needs.problemsTotal;
  const waiting = pending.data?.total ?? 0;
  const running = run?.state === "running";
  const neverImported = run?.state === "not_started";
  const needing = [
    failedCount > 0 && `${failedCount} failed`,
    problemCount > 0 && `${problemCount} done with problems`,
  ].filter(Boolean);
  return (
    <Card
      icon={RefreshCw}
      title="Sync"
      actions={
        !editable ? undefined : neverImported ? (
          <Button icon={CloudDownload} size="sm" onClick={() => onTab("suggested")}>
            Import from Discogs
          </Button>
        ) : (
          <Button
            size="sm"
            icon={RefreshCw}
            disabled={!run}
            busy={running || pull.isPending}
            onClick={() => pull.mutate({ path: { id } })}
          >
            Sync now
          </Button>
        )
      }
    >
      <Facts layout="above">
        <Fact label="Push · on save">
          <Text strong>{!pushes ? "Off on this server" : waiting > 0 ? `${waiting} waiting` : "Up to date"}</Text>
          <Text size="small" muted>
            {needing.length > 0 ? (
              <TextButton onClick={() => scrollToCard("Needs a look")}>{needing.join(" · ")}</TextButton>
            ) : pushes ? (
              "Saved Copies go to Discogs"
            ) : waiting > 0 ? (
              `${waiting} waiting until it's on`
            ) : (
              "Saved Copies stay here"
            )}
          </Text>
        </Fact>
        <Fact label={`Pull · ${run ? every(run) : "…"}`}>
          <Text strong>
            {!run
              ? "…"
              : running
                ? "Pulling now"
                : neverImported
                  ? "Not imported yet"
                  : run.finished_at
                    ? <Time value={run.finished_at} display="relative" />
                    : "Not yet"}
          </Text>
          {run?.next_pull_at && !running && (
            <Text size="small" muted>
              Next <NextPull at={run.next_pull_at} />
            </Text>
          )}
        </Fact>
      </Facts>
      {running && run && (
        <ProgressBar
          label="Reading the Discogs collection"
          value={run.items_total ? run.items_listed / run.items_total : undefined}
          amount={`${formatNumber(run.items_listed)}${run.items_total != null ? ` of ${formatNumber(run.items_total)}` : ""} items read`}
        />
      )}
      {run && !running && !neverImported && (
        <Text size="small" muted>
          <Strong>Last Discogs pull:</Strong> {pullSummary(run)}
        </Text>
      )}
      {run?.error && !running && <Notice tone="danger">{sentence(run.error)}</Notice>}
      {(run?.conflicts ?? 0) > 0 && (
        <Notice tone="warning" actions={editable ? <Button icon="show" onClick={() => onTab("conflicts")}>Resolve</Button> : undefined}>
          {run!.conflicts === 1
            ? "A field was changed both here and on Discogs since the last sync."
            : `${run!.conflicts} fields were changed both here and on Discogs since the last sync.`}{" "}
          Nothing was overwritten.
        </Notice>
      )}
    </Card>
  );
}
