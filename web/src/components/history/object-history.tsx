// An object's History (#541): its Change sets newest first, each with only
// its Changes to the object (`GET /api/history/{object}/{id}`), 20 at a
// time, ending with "History starts here" for one older than the history.
// The Release, Collection, Media library and Location pages show it as a
// tab, the Copy Sheet as one of its own, and the Artist page as a card.

import { useInfiniteQuery } from "@tanstack/react-query";
import { Button, Divider, HistoryDay, ItemRow, ItemRows, NarrowPage, Row, Skeleton, Stack, Text } from "kumimono";
import { History } from "lucide-react";

import type { ChangeSet, HistoryObject } from "@/client";
import { getHistoryInfiniteOptions } from "@/client/@tanstack/react-query.gen";
import { EmptyState, ErrorAlert } from "@/components/states";
import { errorMessage } from "@/lib/format";

import { ChangeSetEntry } from "./card";
import { HistoryNames } from "./fields";
import { dayOf, objectName } from "./words";

const pageSize = 20;

export function useObjectHistory(object: HistoryObject, id: number, limit = pageSize) {
  return useInfiniteQuery({
    ...getHistoryInfiniteOptions({ path: { object, id }, query: { limit } }),
    initialPageParam: 0,
    getNextPageParam: (last, pages) => {
      const loaded = pages.reduce((n, page) => n + page.change_sets.length, 0);
      return loaded < last.total && last.change_sets.length > 0 ? loaded : undefined;
    },
  });
}

/** A day's outline while the history loads. */
function HistorySkeleton() {
  return (
    <ItemRows label="Loading the history">
      {Array.from({ length: 3 }, (_, i) => (
        <ItemRow key={i} title="" description={<Skeleton width="1/3" />}>
          <Skeleton width="2/3" />
        </ItemRow>
      ))}
    </ItemRows>
  );
}

/** The sets by the day they were made, the newest first. */
function byDay(sets: ChangeSet[]): { day: string; sets: ChangeSet[] }[] {
  const days: { day: string; sets: ChangeSet[] }[] = [];
  for (const set of sets) {
    const day = dayOf(set.made_at);
    const last = days[days.length - 1];
    if (last?.day === day) last.sets.push(set);
    else days.push({ day, sets: [set] });
  }
  return days;
}

type Props = {
  object: HistoryObject;
  id: number;
  /** The object's name, for "No Changes yet". */
  name: string;
  /** A Release's Media now, to name its Tracks. */
  media?: { id: number; position: number }[];
  /** Left over from before Kumimono, and ignored. */
  className?: string;
  /** How many sets a page holds: fewer in a card. */
  limit?: number;
};

export function ObjectHistory(props: Props) {
  return (
    <NarrowPage>
      <Sets {...props} />
    </NarrowPage>
  );
}

function Sets({ object, id, name, media, limit }: Props) {
  const history = useObjectHistory(object, id, limit);
  const sets = history.data?.pages.flatMap((page) => page.change_sets) ?? [];
  const startsHere = history.data?.pages[0]?.history_starts_here ?? false;

  if (history.isPending) return <HistorySkeleton />;
  if (history.isError) {
    return (
      <ErrorAlert title="Couldn't load the history" onRetry={() => void history.refetch()}>
        {errorMessage(history.error)}
      </ErrorAlert>
    );
  }
  if (sets.length === 0) {
    return (
      <EmptyState icon={History} title="No Changes yet">
        {startsHere
          ? `${name} hasn't changed since Discurator started keeping a history. Changes from now on show here.`
          : `Changes to this ${objectName(object)} show here.`}
      </EmptyState>
    );
  }
  return (
    <HistoryNames>
      <Stack gap="groups">
        {byDay(sets).map(({ day, sets: made }) => (
          <HistoryDay key={day} title={day}>
            {made.map((set) => (
              <ChangeSetEntry key={set.id} set={set} others={sets} media={media} />
            ))}
          </HistoryDay>
        ))}
        {history.hasNextPage ? (
          <Row>
            <Button icon="chevronDown" onClick={() => void history.fetchNextPage()} busy={history.isFetchingNextPage}>
              Show older Changes
            </Button>
          </Row>
        ) : (
          startsHere && (
            <Stack gap="related">
              <Divider>History starts here</Divider>
              <Text size="small" muted>
                {name} was added before Discurator kept a history, so what came before isn't known.
              </Text>
            </Stack>
          )
        )}
      </Stack>
    </HistoryNames>
  );
}
