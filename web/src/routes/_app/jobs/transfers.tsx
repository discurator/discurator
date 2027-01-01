// Jobs › Transfers (#522; design: "Jobs › Transfers"): every Holding copied
// or moved to another library, and every Rip going into another Agent's,
// over `GET /api/transfers`, by time: Active, Finished, Failed and All, with
// the filters every list of work has (`components/jobs/work-filters.ts`,
// #1233). Each says where it's from and going, its progress, why it
// waits or failed, and Retry or Stop. An Administrator's.

import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { createFileRoute, useNavigate } from "@tanstack/react-router";
import {
  Button,
  type ColumnChoice,
  EmptyState,
  EmptyValue,
  Fact,
  Facts,
  type ListColumn,
  ListPage,
  ListToolbar,
  ListView,
  MenuItem,
  PageFooter,
  Pager,
  ProgressCell,
  QuickFilter,
  Row,
  type RowActions,
  Stack,
  Strong,
  Text,
  TextCell,
  TimeCell,
  TitleCell,
  useIsPhone,
  useRowsPerPage,
} from "kumimono";
import { ArrowLeftRight } from "lucide-react";
import { useCallback, useState } from "react";

import type { Transfer } from "@/client";
import { listTransfersOptions } from "@/client/@tanstack/react-query.gen";
import { AdminNotice } from "@/components/admin-notice";
import { loadError, NoneMatch } from "@/components/browse/list-parts";
import { useAgents, useMediaLibraries } from "@/components/jobs/hooks";
import { emptyTitle, type JobsTab, tabChoices, tabOf } from "@/components/jobs/jobs";
import { JobsSections } from "@/components/jobs/sections";
import {
  isWorkFiltered,
  noWorkFilters,
  transferStarters,
  useWorkFilters,
  validateWorkSearch,
  workQuery,
  type WorkSearch,
} from "@/components/jobs/work-filters";
import { StopConfirm } from "@/components/stop-confirm";
import {
  filesLine,
  fromLine,
  isActive,
  kindLine,
  progressLine,
  progressOf,
  shortName,
  stateNote,
  stopConsequence,
  stoppable,
  tabStates,
  toLine,
  TransferState,
  useTransferActions,
  useTransferFolders,
} from "@/components/transfers/transfers";
import { useIsAdmin } from "@/lib/admin";
import { useListView } from "@/lib/list-views";

type TransfersSearch = WorkSearch & { view?: JobsTab; page?: number };

function validateSearch(raw: Record<string, unknown>): TransfersSearch {
  const number = (value: unknown) => {
    const parsed = Number(value);
    return Number.isInteger(parsed) && parsed > 0 ? parsed : undefined;
  };
  return { ...validateWorkSearch(raw, transferStarters), view: tabOf(raw.view), page: number(raw.page) };
}

/** The columns the Columns menu offers, in order. */
const columnChoices: ColumnChoice[] = [
  { id: "transfer", label: "Transfer", alwaysShown: true },
  { id: "to", label: "To" },
  { id: "progress", label: "Progress" },
  { id: "state", label: "State" },
  { id: "why", label: "Why" },
  { id: "started", label: "Started" },
];

export const Route = createFileRoute("/_app/jobs/transfers")({
  staticData: { title: "Jobs" },
  validateSearch,
  component: Page,
});

function Page() {
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const admin = useIsAdmin();
  const phone = useIsPhone();
  const libraries = useMediaLibraries();
  const agents = useAgents();
  const view = search.view ?? "active";
  const page = search.page ?? 1;
  const listView = useListView("transfers");
  const pageSize = useRowsPerPage();
  const update = useCallback(
    (patch: Partial<TransfersSearch>) => void navigate({ search: (prev) => ({ ...prev, page: undefined, ...patch }), replace: "q" in patch }),
    [navigate],
  );
  const filter = workQuery(search);
  const filtered = isWorkFiltered(search);
  const work = useWorkFilters({ what: "Transfers", search, update, libraries, agents, starters: transferStarters });
  const list = useQuery({
    ...listTransfersOptions({
      query: { ...filter, order: search.order, state: tabStates[view], limit: pageSize, offset: (page - 1) * pageSize },
    }),
    enabled: admin,
    placeholderData: keepPreviousData,
  });
  const counts = {
    active: useQuery({ ...listTransfersOptions({ query: { ...filter, state: tabStates.active, limit: 1 } }), enabled: admin }).data?.total,
    failed: useQuery({ ...listTransfersOptions({ query: { ...filter, state: tabStates.failed, limit: 1 } }), enabled: admin }).data?.total,
  };
  const rows = list.data?.transfers ?? [];
  const folders = useTransferFolders(rows);
  const { retry, stop } = useTransferActions();
  const [stopping, setStopping] = useState<Transfer>();
  const [asking, setAsking] = useState(false);

  if (!admin) {
    return (
      <ListPage>
        <AdminNotice>
          <Strong>Only an Administrator can copy or move Holdings between Media libraries.</Strong>
        </AdminNotice>
      </ListPage>
    );
  }

  const ask = (t: Transfer) => {
    setStopping(t);
    setAsking(true);
  };
  const actions = (t: Transfer): RowActions | undefined => {
    if (t.state === "failed") {
      return { action: { label: "Retry", icon: "retry", onSelect: () => !retry.isPending && retry.mutate({ path: { id: t.id } }) } };
    }
    if (!stoppable(t)) return undefined;
    return {
      menu: (
        <MenuItem icon="stop" danger disabled={stop.isPending} onSelect={() => ask(t)}>
          Stop Transfer
        </MenuItem>
      ),
    };
  };
  const columns: ListColumn<Transfer>[] = [
    {
      id: "transfer",
      header: "Transfer",
      phone: "title",
      cell: (t) => (
        <TitleCell
          mono={folders.has(t.id)}
          detail={
            phone ? (
              <>
                {kindLine(t, agents)} · to {toLine(t, libraries, agents)}
              </>
            ) : (
              kindLine(t, agents)
            )
          }
        >
          {shortName(folders.get(t.id), t)}
        </TitleCell>
      ),
    },
    {
      id: "to",
      header: "To",
      cell: (t) => (
        <TextCell detail={<>from {fromLine(t, libraries, agents)}</>}>{toLine(t, libraries, agents)}</TextCell>
      ),
    },
    {
      id: "progress",
      header: "Progress",
      width: "fit",
      cell: (t) => (
        <ProgressCell value={progressOf(t)} ended={!isActive(t)}>
          {filesLine(t)}
        </ProgressCell>
      ),
    },
    {
      id: "state",
      header: "State",
      width: "fit",
      phone: "status",
      cell: (t) => <TransferState transfer={t} />,
    },
    {
      id: "why",
      header: "Why",
      phone: "meta",
      cell: (t) => {
        const note = stateNote(t) ?? (phone ? filesLine(t) : undefined);
        return note ? <TextCell>{note}</TextCell> : <EmptyValue />;
      },
    },
    {
      id: "started",
      header: "Started",
      width: "fit",
      cell: (t) => <TimeCell value={t.created_at} display="relative" />,
    },
  ];
  // A row opens to the whole of what its columns cut short, and on phones
  // to what its More menu has.
  const details = (t: Transfer) => (
    <Stack gap="related">
      <Facts>
        <Fact label="From">{fromLine(t, libraries, agents)}</Fact>
        <Fact label="To">{toLine(t, libraries, agents)}</Fact>
        <Fact label="Progress">{progressLine(t)}</Fact>
        {stateNote(t) && <Fact label="Why">{stateNote(t)}</Fact>}
      </Facts>
      {phone && stoppable(t) && (
        <Row>
          <Button icon="stop" variant="danger-subtle" size="lg" disabled={stop.isPending} onClick={() => ask(t)}>
            Stop Transfer
          </Button>
        </Row>
      )}
    </Stack>
  );
  const reset = () => update(noWorkFilters);

  return (
    <ListPage>
      <JobsSections />
      <ListToolbar
        quickFilter={
          <QuickFilter
            label="Transfers to show"
            value={view}
            onValueChange={(v) => update({ view: tabOf(v) })}
            choices={tabChoices(counts)}
          />
        }
        search={work.field}
        filters={work.filters}
        onReset={reset}
        columns={{ choices: columnChoices, hidden: listView.hidden, onHiddenChange: listView.setHidden }}
        sort={work.sorting}
      />
      <Text size="small" muted>
        Between two Agents the files go through the server, 2 GB at a time, and wait while either Agent is offline.
        Stopping one takes back what it has placed; a move can't be stopped once its Holding has switched.
      </Text>
      <ListView<Transfer>
        label="Transfers"
        columns={columns}
        rows={rows}
        getRowId={(t) => String(t.id)}
        getRowLabel={(t) => shortName(folders.get(t.id), t)}
        // What the User hides is the table's columns.
        hiddenColumns={phone ? undefined : listView.hidden}
        sorts={work.sorting?.sorts}
        sort={work.sorting?.value}
        onSortChange={work.sorting?.onValueChange}
        actions={actions}
        details={details}
        loading={list.isPending}
        busy={list.isPlaceholderData}
        error={list.isError ? loadError("the Transfers", list.error, () => void list.refetch()) : undefined}
        empty={
          list.isPlaceholderData ? undefined : filtered ? (
            <NoneMatch what="Transfers" onReset={reset} />
          ) : (
            <EmptyState icon={ArrowLeftRight} title={emptyTitle("Transfers", view)}>
              Copy or move Holdings to another Media library from a Media library's Holdings, or one from its Release's Files tab.
            </EmptyState>
          )
        }
      />
      {rows.length > 0 && (
        <PageFooter>
          <Pager
            page={page}
            pageSize={pageSize}
            total={list.data?.total ?? 0}
            noun="Transfers"
            onPageChange={(p) => void navigate({ search: (prev) => ({ ...prev, page: p > 1 ? p : undefined }) })}
          />
        </PageFooter>
      )}
      <StopConfirm
        what="Transfer"
        description={
          stopping && stopConsequence(stopping, libraries.get(stopping.target_media_library_id)?.name ?? "the library")
        }
        open={asking}
        onOpenChange={setAsking}
        busy={stop.isPending}
        onConfirm={() =>
          stopping && stop.mutate({ path: { id: stopping.id } }, { onSettled: () => setAsking(false) })
        }
      />
    </ListPage>
  );
}
