import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { EmptyState, ListPage, ListToolbar, ListView, QuickFilter, Text, useIsPhone, useRowsPerPage } from "kumimono";
import { ListChecks } from "lucide-react";
import { useCallback, useMemo } from "react";

import type { JobKind, JobSummary } from "@/client";
import { listJobsOptions } from "@/client/@tanstack/react-query.gen";
import { yesNoFilter } from "@/components/browse/filter-sections";
import { loadError, NoneMatch, Paging } from "@/components/browse/list-parts";
import { pageCount, usePaging } from "@/components/browse/paging";
import { useAgents, useJobSummary, useMediaLibraries } from "@/components/jobs/hooks";
import { JobLogSheet } from "@/components/jobs/job-log-sheet";
import { JobsSections } from "@/components/jobs/sections";
import { isWorkFiltered, noWorkFilters, useWorkFilters } from "@/components/jobs/work-filters";
import {
  jobActions,
  jobColumnChoices,
  jobColumns,
  type Lookups,
  useRetryJob,
} from "@/components/jobs/job-table";
import {
  activeQuery,
  emptyTitle,
  jobName,
  type JobsFilters,
  type JobsSearch,
  type JobsTab,
  kindName,
  knownKinds,
  listQuery,
  tabChoices,
  tabOf,
  validateSearch,
} from "@/components/jobs/jobs";
import { useStopJob } from "@/components/jobs/stop-job";
import { SummaryLine } from "@/components/shell/summary-line";
import { useIsAdmin } from "@/lib/admin";
import { formatNumber } from "@/lib/format";
import { currentRow, restoreListView, useListView, useRememberSearch } from "@/lib/list-views";

export const Route = createFileRoute("/_app/jobs/")({
  staticData: { title: "Jobs" },
  validateSearch,
  // Opened with no parameters: the User's saved tab and filters (#384).
  beforeLoad: (load) => restoreListView(load, "jobs", "/jobs", validateSearch),
  component: Page,
});

function Page() {
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const phone = useIsPhone();
  const admin = useIsAdmin();
  const agents = useAgents();
  const libraries = useMediaLibraries();
  const lookups: Lookups = useMemo(() => ({ agents, libraries }), [agents, libraries]);

  const tab = search.tab ?? "active";
  const page = search.page ?? 1;
  const filters: JobsFilters = {
    q: search.q,
    library: search.library,
    agent: search.agent,
    started_by: search.started_by,
    kind: search.kind,
    superseded: search.superseded,
  };
  const filtered = isWorkFiltered(filters) || !!filters.kind?.length || filters.superseded !== undefined;

  const update = useCallback(
    (patch: Partial<JobsSearch>) =>
      void navigate({ search: (prev) => ({ ...prev, page: undefined, ...patch }), replace: "q" in patch }),
    [navigate],
  );
  const onPage = useCallback((to: number | undefined) => update({ page: to }), [update]);
  const openLog = useCallback(
    (id: number | undefined) => void navigate({ search: (prev) => ({ ...prev, job: id }) }),
    [navigate],
  );
  const reset = () => update({ ...noWorkFilters, kind: undefined, superseded: undefined });
  const work = useWorkFilters({ what: "Jobs", search, update, libraries, agents });

  // Items per page: the URL's (a shared link), else the User's, else 50.
  const listView = useListView("jobs");
  useRememberSearch(listView, search);
  const limit = useRowsPerPage(search.size ?? listView.pageSize);

  const list = useQuery({
    ...listJobsOptions({ query: listQuery(tab, { ...filters, order: search.order }, limit, (page - 1) * limit) }),
    placeholderData: keepPreviousData,
  });
  const jobs = list.data?.jobs ?? [];
  const total = list.data?.total ?? 0;
  usePaging({ page, pages: pageCount(total, limit), settled: !!list.data && !list.isPlaceholderData, onPage });
  const counts: Partial<Record<JobsTab, number>> = {
    active: useQuery(listJobsOptions({ query: listQuery("active", filters, 1) })).data?.total,
    failed: useQuery(listJobsOptions({ query: listQuery("failed", filters, 1) })).data?.total,
  };
  const running = useQuery(listJobsOptions({ query: { state: ["running"], limit: 1 } })).data?.total;
  const queued = useQuery(listJobsOptions({ query: { state: ["queued"], limit: 1 } })).data?.total;

  const stop = useStopJob();
  const retry = useRetryJob();
  const sheetJob = useSheetJob(search.job, [list.data?.jobs]);

  return (
    <ListPage>
      {running != null && queued != null && (
        <SummaryLine
          items={
            running === 0 && queued === 0
              ? ["Nothing running"]
              : [`${formatNumber(running)} running`, `${formatNumber(queued)} queued`]
          }
        />
      )}

      <JobsSections />

      <ListToolbar
        quickFilter={
          <QuickFilter
            label="Jobs to show"
            value={tab}
            onValueChange={(v) => update({ tab: tabOf(v) })}
            choices={tabChoices(counts)}
          />
        }
        search={work.field}
        filters={[
          ...work.filters,
          {
            id: "kind",
            type: "multiple",
            label: "Type",
            options: knownKinds.map((k) => ({ value: k, label: kindName(k) })),
            value: filters.kind ?? [],
            onValueChange: (kinds) => update({ kind: kinds.length ? (kinds as JobKind[]) : undefined }),
          },
          // Retried, or done again on its Holding since: a failure that no
          // longer matters (#1096). "No" is the failures still to see to.
          yesNoFilter(
            "superseded",
            "Follow-up",
            { yes: "Retried or succeeded since", no: "None yet" },
            filters.superseded,
            (superseded) => update({ superseded }),
          ),
        ]}
        onReset={reset}
        columns={{ choices: jobColumnChoices, hidden: listView.hidden, onHiddenChange: listView.setHidden }}
        sort={work.sorting}
      />

      {!admin && (
        <Text size="small" muted>
          Only an Administrator can start, stop or retry a Job. Retag Jobs planned from your catalogue edits still run on
          their own.
        </Text>
      )}

      {/* Above the list: the page footer holds the pages, so nothing comes after it. */}
      <Text size="small" muted>
        Jobs update live. A Job for an offline Agent waits, and starts when its Agent connects again.
      </Text>

      <ListView<JobSummary>
        label="Jobs"
        columns={jobColumns(lookups, phone, openLog)}
        rows={jobs}
        getRowId={(job) => String(job.id)}
        current={currentRow(search.job)}
        getRowLabel={jobName}
        // What the User hides is the table's columns.
        hiddenColumns={phone ? undefined : listView.hidden}
        sorts={work.sorting?.sorts}
        sort={work.sorting?.value}
        onSortChange={work.sorting?.onValueChange}
        actions={(job) => jobActions(job, { admin, stop, retry, onLog: openLog })}
        loading={list.isPending}
        busy={list.isPlaceholderData}
        error={list.isError ? loadError("the Jobs", list.error, () => void list.refetch()) : undefined}
        empty={list.isPlaceholderData ? undefined : <Empty tab={tab} filtered={filtered} onReset={reset} />}
      />
      {jobs.length > 0 && (
        <Paging
          page={page}
          total={total}
          limit={limit}
          onPage={onPage}
          onPageSize={(size) => {
            listView.setPageSize(size);
            update({ size: undefined });
          }}
          noun="Jobs"
        />
      )}

      {stop.confirm}
      <JobLogSheet
        open={search.job != null}
        job={sheetJob}
        lookups={lookups}
        onClose={() => openLog(undefined)}
        onOpen={openLog}
      />
    </ListPage>
  );
}

/**
 * The open log's job: its row in a list at hand, or else the job without
 * its plan. Both are kept current from `job_changed`.
 */
function useSheetJob(id: number | undefined, lists: (JobSummary[] | undefined)[]): JobSummary | undefined {
  const active = useQuery(listJobsOptions({ query: activeQuery })).data?.jobs;
  const row = [...lists, active].flatMap((jobs) => jobs ?? []).find((job) => job.id === id);
  const job = useJobSummary(id, !row);
  return row ?? job.data;
}

function Empty({ tab, filtered, onReset }: { tab: JobsTab; filtered: boolean; onReset: () => void }) {
  if (filtered) return <NoneMatch what="Jobs" onReset={onReset} />;
  const text: Record<JobsTab, string> = {
    active: "Jobs that write, move or tag files in a Media library show here while they run.",
    finished: "Jobs that are done or were stopped show here.",
    failed: "A Job that stops because an operation couldn't be done shows here, with why.",
    all: "Jobs that write, move or tag files in a Media library show here.",
  };
  return (
    <EmptyState icon={ListChecks} title={emptyTitle("Jobs", tab)}>
      {text[tab]}
    </EmptyState>
  );
}

