// The AccurateRip drive offset list (#431): whether the server has one, and,
// for an Administrator, fetching it from AccurateRip with one button. Drives'
// read offsets are looked up in it. The list is AccurateRip's, so the server
// only says how many drives it has and when it was fetched, never what it says.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Button, Card, Code, Row, Skeleton, Stack, Text, toast } from "kumimono";

import type { DriveOffsetStatus } from "@/client";
import {
  fetchDriveOffsetListMutation,
  getDriveOffsetListOptions,
  getDriveOffsetListQueryKey,
} from "@/client/@tanstack/react-query.gen";
import { ErrorAlert } from "@/components/states";
import { day, errorMessage, formatNumber } from "@/lib/format";
import { keepAnswer } from "@/live/stale";

/** The card's title, which an unknown offset scrolls to. */
export const DRIVE_OFFSETS_TITLE = "Drive read offsets";

/** "AccurateRip drive offsets: 4,812 drives, fetched 18 Nov 2026", or that there's none. */
export function offsetListLine(status: DriveOffsetStatus): string {
  const list = status.list;
  if (!list) return "No drive offset list: offsets are unknown until fetched or set by hand.";
  return [
    `AccurateRip drive offsets: ${formatNumber(list.drives)} drives`,
    list.fetched_at && `fetched ${day(list.fetched_at)}`,
  ]
    .filter(Boolean)
    .join(", ");
}

export function DriveOffsetsCard({ admin }: { admin: boolean }) {
  const queryClient = useQueryClient();
  const status = useQuery(getDriveOffsetListOptions());
  const fetchList = useMutation({
    ...fetchDriveOffsetListMutation(),
    onSuccess: (fresh) => {
      keepAnswer(queryClient, getDriveOffsetListQueryKey(), fresh);
      toast.success(`Fetched ${fresh.list ? formatNumber(fresh.list.drives) : "no"} drives from AccurateRip`, {
        description: "Every Drive's read offset was looked up again. Overrides stay.",
      });
    },
    onError: (error) => toast.danger("The list wasn't fetched", { description: errorMessage(error) }),
  });

  return (
    <Card title={DRIVE_OFFSETS_TITLE}>
      {status.isPending ? (
        <Skeleton width="2/3" />
      ) : status.isError ? (
        <ErrorAlert title="Couldn't load the drive offset list's state" onRetry={() => void status.refetch()}>
          {errorMessage(status.error)}
        </ErrorAlert>
      ) : (
        <OffsetList
          status={status.data}
          fetching={fetchList.isPending}
          onFetch={admin ? () => fetchList.mutate({}) : undefined}
        />
      )}
      <Text size="small" muted>
        Each Drive's read offset is looked up in AccurateRip's list of drives. It's fetched for this server only when an
        Administrator asks, and never shared: the list is AccurateRip's.
      </Text>
    </Card>
  );
}

function OffsetList({
  status,
  fetching,
  onFetch,
}: {
  status: DriveOffsetStatus;
  fetching: boolean;
  /** Fetches the list, for an Administrator. */
  onFetch: (() => void) | undefined;
}) {
  const { kept, list } = status;
  return (
    <>
      <Text>{offsetListLine(status)}</Text>
      {kept === "configured" ? (
        <Text size="small" muted>
          It is the file <Code>drive_offsets</Code> in the server's configuration names, so it's updated there, not
          here.
        </Text>
      ) : (
        onFetch && (
          <Stack gap="related">
            <Row>
              <Button icon={list ? "retry" : "download"} disabled={kept === "nowhere"} busy={fetching} onClick={onFetch}>
                {list ? "Fetch again" : "Fetch from AccurateRip"}
              </Button>
            </Row>
            {kept === "nowhere" && (
              <Text size="small" muted>
                The server has no data directory to keep it in (<Code>data_dir</Code> in its configuration).
              </Text>
            )}
          </Stack>
        )
      )}
    </>
  );
}
