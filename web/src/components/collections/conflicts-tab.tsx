// A Collection's Conflicts tab ("Collection · resolve Discogs conflicts"):
// each field changed both here and on Discogs since the two last agreed,
// grouped by Copy, with both values. The User keeps Discurator's (pushed to
// Discogs) or takes Discogs', field by field, then applies the decisions.

import { Link } from "@tanstack/react-router";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Button,
  EmptyState,
  Notice,
  ObjectLine,
  PageFooter,
  RetryButton,
  Row,
  Skeleton,
  Stack,
  Text,
  Time,
  toast,
  ValuePick,
  ValuePicks,
} from "kumimono";
import { CircleCheck, Clock, Disc3, RefreshCw } from "lucide-react";
import { useMemo, useState } from "react";

import type { Collection, DiscogsConflict, DiscogsConflictSide, DiscogsSyncField } from "@/client";
import {
  listDiscogsConflictsOptions,
  listDiscogsFoldersOptions,
  resolveDiscogsConflictsMutation,
} from "@/client/@tanstack/react-query.gen";
import { coverImage } from "@/components/browse/list-parts";
import { conditionNames } from "@/components/browse/search";
import { CreditName, TextName } from "@/components/catalogue/names";
import { copyLink } from "@/components/copy/open";
import { pathText, useLocations } from "@/lib/catalogue";
import { day, errorMessage, formatNumber } from "@/lib/format";
import type { CollectionTab } from "@/routes/_app/collections/$id";

const fieldNames: Record<DiscogsSyncField, string> = {
  folder: "Folder",
  media_condition: "Media Condition",
  sleeve_condition: "Sleeve Condition",
  sleeve_type: "Sleeve type",
  notes: "Notes",
  item: "Discogs item",
};

/** How a side's value reads: a grade with its name, a folder's name, text, or none. */
export function valueText(
  field: DiscogsSyncField,
  value: unknown,
  side: DiscogsConflictSide,
  folders: Map<number, string>,
): string {
  if (field === "item") return side === "discogs" ? "Gone from the Discogs collection" : "A Copy here";
  if (value == null || value === "") {
    if (field === "media_condition" || field === "sleeve_condition") return "Not graded";
    if (field === "folder") return "No folder";
    return "None";
  }
  if (field === "folder" && typeof value === "number") return folders.get(value) ?? `Folder ${value}`;
  if ((field === "media_condition" || field === "sleeve_condition") && typeof value === "string") {
    const name = conditionNames[value as keyof typeof conditionNames];
    return name ? `${value} · ${name}` : value;
  }
  return String(value);
}

/** The two choices' labels for a field. */
function choices(field: DiscogsSyncField): Record<DiscogsConflictSide, string> {
  return field === "item"
    ? { discurator: "Add it to Discogs again", discogs: "Delete the Copy" }
    : { discurator: "Keep Discurator's", discogs: "Take Discogs'" };
}

export function ConflictsTab({ collection, onTab }: { collection: Collection; onTab: (tab: CollectionTab) => void }) {
  const id = collection.id;
  const linked = !!collection.discogs_username;
  const conflicts = useQuery({ ...listDiscogsConflictsOptions({ path: { id }, query: { limit: 500 } }), enabled: linked });
  const folders = useQuery({ ...listDiscogsFoldersOptions({ path: { id } }), enabled: linked });
  const folderNames = useMemo(
    () => new Map((folders.data?.folders ?? []).map((f) => [f.id, f.name])),
    [folders.data],
  );
  const [decided, setDecided] = useState<Map<number, DiscogsConflictSide>>(new Map());
  const queryClient = useQueryClient();
  const resolve = useMutation({
    ...resolveDiscogsConflictsMutation(),
    onSuccess: (result) => {
      void queryClient.invalidateQueries();
      const done = result.resolved.length;
      if (done) toast.success(`${done} ${done === 1 ? "Discogs conflict" : "Discogs conflicts"} resolved`);
      for (const refused of result.refused) toast.danger(refused.message);
      setDecided(new Map());
    },
    onError: (error) => toast.danger(errorMessage(error)),
  });

  const groups = useMemo(() => {
    const byCopy = new Map<number, DiscogsConflict[]>();
    for (const conflict of conflicts.data?.conflicts ?? []) {
      byCopy.set(conflict.copy_id, [...(byCopy.get(conflict.copy_id) ?? []), conflict]);
    }
    return [...byCopy.values()];
  }, [conflicts.data]);

  if (!linked) {
    return (
      <EmptyState icon={CircleCheck} title="No Discogs conflicts">
        {collection.name} isn't linked to Discogs, so nothing can conflict.
      </EmptyState>
    );
  }
  if (conflicts.isPending) {
    return (
      <Stack>
        <Skeleton width="1/2" />
        <Skeleton />
      </Stack>
    );
  }
  if (conflicts.isError) {
    return (
      <Notice
        tone="danger"
        title="Couldn't load the Discogs conflicts"
        actions={<RetryButton onClick={() => void conflicts.refetch()} />}
      >
        {errorMessage(conflicts.error)}
      </Notice>
    );
  }
  const list = conflicts.data.conflicts;
  if (list.length === 0) {
    return (
      <EmptyState
        icon={CircleCheck}
        title="No Discogs conflicts"
        actions={
          <Button icon={RefreshCw} onClick={() => onTab("discogs")}>See syncing</Button>
        }
      >
        Nothing was changed both here and on Discogs since the last sync.
      </EmptyState>
    );
  }
  // Decisions on conflicts that are gone (resolved elsewhere) don't count.
  const live = [...decided].filter(([conflictId]) => list.some((c) => c.id === conflictId));
  const decide = (conflictId: number, side: DiscogsConflictSide) =>
    setDecided((prev) => new Map(prev).set(conflictId, side));
  const undecide = (group: DiscogsConflict[]) =>
    setDecided((prev) => {
      const next = new Map(prev);
      for (const { id: conflictId } of group) next.delete(conflictId);
      return next;
    });

  return (
    <Stack gap="groups">
      <Text muted>
        Neither side wins by itself. For each field, keep the value in Discurator (it's pushed to Discogs) or take
        the one from Discogs.
      </Text>
      {groups.map((group) => (
        <CopyConflicts
          key={group[0].copy_id}
          group={group}
          folders={folderNames}
          decided={decided}
          onDecide={decide}
          onClear={() => undecide(group)}
        />
      ))}
      {conflicts.data.total > list.length && (
        <Text size="small" muted>
          {formatNumber(conflicts.data.total - list.length)} more show once these are resolved.
        </Text>
      )}
      <PageFooter>
        <Text size="small" muted numbers>
          {list.length} {list.length === 1 ? "field" : "fields"} in {groups.length}{" "}
          {groups.length === 1 ? "Copy" : "Copies"} · {live.length} decided
        </Text>
        <Row>
          <Button icon="clear" disabled={live.length === 0} onClick={() => setDecided(new Map())}>
            Clear
          </Button>
          <Button
            icon="check"
            variant="primary"
            disabled={live.length === 0}
            busy={resolve.isPending}
            onClick={() =>
              resolve.mutate({
                path: { id },
                body: { decisions: live.map(([conflict_id, keep]) => ({ conflict_id, keep })) },
              })
            }
          >
            Apply {live.length} {live.length === 1 ? "decision" : "decisions"}
          </Button>
        </Row>
      </PageFooter>
    </Stack>
  );
}

function CopyConflicts({
  group,
  folders,
  decided,
  onDecide,
  onClear,
}: {
  group: DiscogsConflict[];
  folders: Map<number, string>;
  decided: Map<number, DiscogsConflictSide>;
  onDecide: (conflictId: number, side: DiscogsConflictSide) => void;
  /** Takes back what's decided about this Copy. */
  onClear: () => void;
}) {
  const first = group[0];
  const locations = useLocations();
  const location = first.location_id == null ? undefined : locations.byId.get(first.location_id);
  const release = first.release;
  return (
    <Stack>
      <ObjectLine
        size="lg"
        picture={{ image: coverImage(release.front_image), placeholder: Disc3 }}
        title={<TextName text={release.title} />}
        description={
          <>
            <CreditName credit={release.artist_credit} />
            {location && pathText(location)}
          </>
        }
        link={<Link {...copyLink(first.copy_id)} />}
        status={
          group.some((conflict) => decided.has(conflict.id)) ? (
            <Button icon={Clock} size="sm" onClick={onClear}>
              Decide later
            </Button>
          ) : undefined
        }
      />
      <ValuePicks label={`Discogs conflicts on ${release.title.display.value}`}>
        {group.map((conflict) => {
          const labels = choices(conflict.field);
          const here = valueText(conflict.field, conflict.local, "discurator", folders);
          const there = valueText(conflict.field, conflict.discogs, "discogs", folders);
          return (
            <ValuePick
              key={conflict.id}
              label={fieldNames[conflict.field]}
              options={[
                {
                  value: "discurator",
                  label: labels.discurator,
                  result: here,
                  note: `Discurator: ${here} (${conflict.synced_at ? `changed here since ${day(conflict.synced_at)}` : "never seen in step"})`,
                },
                {
                  value: "discogs",
                  label: labels.discogs,
                  result: there,
                  note: (
                    <>
                      Discogs: {there} (seen <Time value={conflict.updated_at} display="relative" />)
                    </>
                  ),
                  danger: conflict.field === "item",
                },
              ]}
              value={decided.get(conflict.id)}
              onValueChange={(side) => onDecide(conflict.id, side as DiscogsConflictSide)}
            />
          );
        })}
      </ValuePicks>
    </Stack>
  );
}
