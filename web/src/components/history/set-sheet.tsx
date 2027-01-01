// One Change set in a Sheet over Recent Changes (#541, design "a system run
// of 624 Changes, opened"): who, how and when, what it did in a line, Undo,
// and its Changes, 50 a page, each opening into its fields.

import { keepPreviousData, useQuery } from "@tanstack/react-query";
import {
  Badge,
  Button,
  DisclosureRow,
  DisclosureRows,
  Pager,
  Sheet,
  Stack,
  Text,
  useRowsPerPage,
} from "kumimono";
import { SearchX, Undo2 } from "lucide-react";
import { useState } from "react";

import type { ChangeSet } from "@/client";
import { getChangeSetOptions } from "@/client/@tanstack/react-query.gen";
import { EmptyState, ErrorAlert, RowsSkeleton } from "@/components/states";
import { useIsAdmin } from "@/lib/admin";
import { errorMessage, formatNumber } from "@/lib/format";
import { useUserNames } from "@/lib/user-names";

import { canUndo, How, ObjectLink, restoreNote, SetLink, who } from "./card";
import { ChangeFields, HistoryNames } from "./fields";
import { UndoDialog } from "./undo";
import { countsLine, objectName, setTitle, when } from "./words";

export function ChangeSetSheet({ id, onClose }: { id: number | undefined; onClose: () => void }) {
  // The one that closes stays as it was until it's gone.
  const [last, setLast] = useState(id);
  if (id != null && id !== last) setLast(id);
  if (last == null) return null;
  return (
    <HistoryNames>
      <SetSheet key={last} id={last} open={id != null} onClose={onClose} />
    </HistoryNames>
  );
}

function SetSheet({ id, open, onClose }: { id: number; open: boolean; onClose: () => void }) {
  const { nameOf } = useUserNames();
  const admin = useIsAdmin();
  const [page, setPage] = useState(1);
  const pageSize = useRowsPerPage();
  const [undoing, setUndoing] = useState(false);
  const set = useQuery({
    ...getChangeSetOptions({ path: { id }, query: { limit: pageSize, offset: (page - 1) * pageSize } }),
    placeholderData: keepPreviousData,
  });
  const { data } = set;
  const missing = !!set.error && "code" in set.error && set.error.code === "not_found";
  return (
    <>
      <Sheet
        open={open}
        onOpenChange={(next) => !next && onClose()}
        back="Recent Changes"
        label="Change"
        title={data ? setTitle(data) : set.isPending ? "Loading…" : "Not found"}
        badges={data && data.undone_by.length > 0 && <Badge icon={Undo2}>Undone</Badge>}
        detail={
          data && (
            <>
              {who(data, nameOf)} · <How set={data} /> · {when(data.made_at)}
            </>
          )
        }
        actions={
          data &&
          canUndo(data, admin) && (
            <Button size="sm" icon={Undo2} onClick={() => setUndoing(true)}>
              Undo…
            </Button>
          )
        }
        cancel={false}
      >
        {data ? (
          <Loaded set={data} page={page} pageSize={pageSize} onPage={setPage} />
        ) : set.isPending ? (
          <RowsSkeleton rows={5} />
        ) : missing ? (
          <EmptyState icon={SearchX} title="No such change">
            It may have changed only what you can't see.
          </EmptyState>
        ) : (
          <ErrorAlert title="Couldn't load the change" onRetry={() => void set.refetch()}>
            {errorMessage(set.error)}
          </ErrorAlert>
        )}
      </Sheet>
      {undoing && data && <UndoDialog set={data} open={undoing} onOpenChange={setUndoing} />}
    </>
  );
}

const actionNames = { created: "Made", changed: "Changed", deleted: "Deleted" } as const;

function Loaded({
  set,
  page,
  pageSize,
  onPage,
}: {
  set: ChangeSet;
  page: number;
  pageSize: number;
  onPage: (page: number) => void;
}) {
  const note = restoreNote(set);
  const restored = set.undone_by.length > 0;
  const few = set.change_count <= 5;
  return (
    <Stack>
      <Stack gap="title">
        <Text>
          {formatNumber(set.change_count)} {set.change_count === 1 ? "Change" : "Changes"}: {countsLine(set.counts)}.
          {set.run && set.user && " Started in the web app."}
        </Text>
        {set.undoes != null && (
          <Text size="small" muted>
            It undid <SetLink id={set.undoes}>an earlier change</SetLink>.
          </Text>
        )}
        {restored && (
          <Text size="small" muted>
            It was undone by <SetLink id={set.undone_by[set.undone_by.length - 1]}>a later change</SetLink>.
          </Text>
        )}
        {note && (
          <Text size="small" muted>
            {note}
          </Text>
        )}
      </Stack>
      <DisclosureRows label="Changes">
        {set.changes.map((change) => (
          <DisclosureRow
            key={change.id}
            title={change.label}
            description={objectName(change.object)}
            lead={<Badge>{actionNames[change.action]}</Badge>}
            detail={change.fields.length === 1 ? "1 field" : `${change.fields.length} fields`}
            defaultOpen={few}
          >
            <Stack gap="related">
              {/* Deleted, it has no page, until it's brought back. */}
              {(change.action !== "deleted" || restored) && (
                <Text size="small">
                  <ObjectLink change={change} />
                </Text>
              )}
              <ChangeFields change={change} />
            </Stack>
          </DisclosureRow>
        ))}
      </DisclosureRows>
      {set.change_count > pageSize && (
        <Pager page={page} pageSize={pageSize} total={set.change_count} noun="Changes" onPageChange={onPage} />
      )}
    </Stack>
  );
}
