// Jobs › Bulk jobs (#524; design: "Jobs › Bulk jobs"): every library's bulk
// jobs, by time, over `GET /api/bulk-jobs`: Active (planning, dry runs
// and running), Finished, Failed and All, with the filters every list of
// work has (`components/jobs/work-filters.ts`, #1233). A row opens the bulk job's page. An
// Administrator's; someone else gets the notice.

import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { createFileRoute, Link, useNavigate } from "@tanstack/react-router";
import {
  type ColumnChoice,
  EmptyState,
  type ListColumn,
  ListPage,
  ListToolbar,
  ListView,
  PageFooter,
  Pager,
  ProgressCell,
  QuickFilter,
  Strong,
  Text,
  TextCell,
  TimeCell,
  TitleCell,
  useIsPhone,
  useRowsPerPage,
} from "kumimono";
import { ListTodo } from "lucide-react";
import { useCallback } from "react";

import type { BulkJob, ListBulkJobsData } from "@/client";
import { listBulkJobsOptions, listUsersOptions } from "@/client/@tanstack/react-query.gen";
import { AdminNotice } from "@/components/admin-notice";
import { loadError, NoneMatch } from "@/components/browse/list-parts";
import { BulkState, progressOf, progressText } from "@/components/bulk/parts";
import { bulkTitle, leavesBehind, leftBehindNames } from "@/components/bulk/text";
import { useAgents, useMediaLibraries } from "@/components/jobs/hooks";
import { emptyTitle, type JobsTab, tabChoices, tabOf } from "@/components/jobs/jobs";
import { JobsSections } from "@/components/jobs/sections";
import {
  isWorkFiltered,
  noWorkFilters,
  useWorkFilters,
  validateWorkSearch,
  workQuery,
  type WorkSearch,
} from "@/components/jobs/work-filters";
import { useIsAdmin } from "@/lib/admin";
import { useListView } from "@/lib/list-views";
import { useUserNames } from "@/lib/user-names";

/** What each tab asks for: those that finished with Holdings not done are Failed's. */
const tabQueries: Record<JobsTab, NonNullable<ListBulkJobsData["query"]>> = {
  active: { active: true },
  finished: { active: false, failed: false },
  failed: { failed: true },
  all: {},
};

/** The columns the Columns menu offers, in order. */
const columnChoices: ColumnChoice[] = [
  { id: "bulk-job", label: "Bulk job", alwaysShown: true },
  { id: "library", label: "Media library" },
  { id: "state", label: "State" },
  { id: "progress", label: "Progress" },
  { id: "by", label: "By" },
  { id: "started", label: "Started" },
];

type BulkJobsSearch = WorkSearch & { view?: JobsTab; page?: number };

function validateSearch(raw: Record<string, unknown>): BulkJobsSearch {
  const number = (value: unknown) => {
    const parsed = Number(value);
    return Number.isInteger(parsed) && parsed > 0 ? parsed : undefined;
  };
  return { ...validateWorkSearch(raw), view: tabOf(raw.view), page: number(raw.page) };
}

/** The most `GET /api/bulk-jobs` answers at once. */
const mostRows = 100;

export const Route = createFileRoute("/_app/jobs/bulk/")({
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
  const users = useQuery({ ...listUsersOptions(), enabled: admin }).data ?? [];
  const view = search.view ?? "active";
  const page = search.page ?? 1;
  const listView = useListView("bulk_jobs");
  const pageSize = Math.min(useRowsPerPage(), mostRows);
  const update = useCallback(
    (patch: Partial<BulkJobsSearch>) => void navigate({ search: (prev) => ({ ...prev, page: undefined, ...patch }), replace: "q" in patch }),
    [navigate],
  );
  const filter = workQuery(search);
  const filtered = isWorkFiltered(search);
  const work = useWorkFilters({ what: "Bulk jobs", search, update, libraries, agents });
  const list = useQuery({
    ...listBulkJobsOptions({
      query: {
        ...tabQueries[view],
        ...filter,
        order: search.order,
        limit: pageSize,
        offset: (page - 1) * pageSize,
      },
    }),
    enabled: admin,
    placeholderData: keepPreviousData,
  });
  const counts = {
    active: useQuery({ ...listBulkJobsOptions({ query: { ...tabQueries.active, ...filter, limit: 1 } }), enabled: admin }).data?.total,
    failed: useQuery({ ...listBulkJobsOptions({ query: { ...tabQueries.failed, ...filter, limit: 1 } }), enabled: admin }).data?.total,
  };
  const { nameOf } = useUserNames();
  const startedBy = (id: number | null | undefined) => {
    const user = users.find((u) => u.id === id);
    return user && nameOf(user);
  };

  if (!admin) {
    return (
      <ListPage>
        <AdminNotice>
          <Strong>Only an Administrator can run Bulk jobs on a Media library's Holdings.</Strong>
        </AdminNotice>
      </ListPage>
    );
  }

  const rows = list.data?.bulk_jobs ?? [];
  const reset = () => update(noWorkFilters);
  return (
    <ListPage>
      <JobsSections />
      <ListToolbar
        quickFilter={
          <QuickFilter
            label="Bulk jobs to show"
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
        A Bulk job runs one Job per Holding; those are under Jobs too. Start one from a Media library's Holdings: pick them,
        then choose what to do.
      </Text>
      <ListView<BulkJob>
        label="Bulk jobs"
        columns={columns({ phone, libraries, startedBy })}
        rows={rows}
        getRowId={(job) => String(job.id)}
        // What the User hides is the table's columns.
        hiddenColumns={phone ? undefined : listView.hidden}
        sorts={work.sorting?.sorts}
        sort={work.sorting?.value}
        onSortChange={work.sorting?.onValueChange}
        loading={list.isPending}
        busy={list.isPlaceholderData}
        error={list.isError ? loadError("the Bulk jobs", list.error, () => void list.refetch()) : undefined}
        empty={
          list.isPlaceholderData ? undefined : filtered ? (
            <NoneMatch what="Bulk jobs" onReset={reset} />
          ) : (
            <EmptyState icon={ListTodo} title={emptyTitle("Bulk jobs", view)}>
              Pick Holdings in a Media library, then rename them, fix their tags, copy or move them from the bar above
              the list.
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
            noun="Bulk jobs"
            onPageChange={(p) => void navigate({ search: (prev) => ({ ...prev, page: p > 1 ? p : undefined }) })}
          />
        </PageFooter>
      )}
    </ListPage>
  );
}

/** On phones a row is the bulk job over its library and progress, with its state at the end. */
function columns({
  phone,
  libraries,
  startedBy,
}: {
  phone: boolean;
  libraries: ReturnType<typeof useMediaLibraries>;
  startedBy: (id: number | null | undefined) => string | undefined;
}): ListColumn<BulkJob>[] {
  const libraryOf = (job: BulkJob) => libraries.get(job.media_library_id)?.name ?? "…";
  return [
    {
      id: "bulk-job",
      header: "Bulk job",
      phone: "title",
      cell: (job) => (
        <TitleCell
          link={<Link to="/jobs/bulk/$id" params={{ id: job.id }} />}
          detail={
            phone
              ? `${libraryOf(job)} · ${progressText(job)}`
              : leavesBehind(job.action) && `Files left behind: ${leftBehindNames[job.left_behind]}`
          }
        >
          {bulkTitle(job, libraries)}
        </TitleCell>
      ),
    },
    { id: "library", header: "Media library", width: "narrow", cell: (job) => <TextCell>{libraryOf(job)}</TextCell> },
    {
      id: "state",
      header: "State",
      width: "fit",
      phone: "status",
      cell: (job) => <BulkState job={job} short={phone} />,
    },
    {
      id: "progress",
      header: "Progress",
      width: "fit",
      cell: (job) => {
        const progress = progressOf(job);
        return (
          <ProgressCell value={progress} ended={progress == null}>
            {progressText(job)}
          </ProgressCell>
        );
      },
    },
    {
      id: "by",
      header: "By",
      width: "fit",
      cell: (job) => <TextCell>{startedBy(job.created_by) ?? "Someone"}</TextCell>,
    },
    {
      // What the list is sorted by: when it was started, its dry run first.
      id: "started",
      header: "Started",
      width: "fit",
      cell: (job) => <TimeCell value={job.created_at} display="relative" />,
    },
  ];
}
