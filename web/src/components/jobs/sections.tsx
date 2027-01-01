// Jobs' sections (#524; design: "Jobs › Bulk jobs"): every long-running piece
// of work is under Jobs. Jobs (each job), and for an Administrator Bulk jobs
// (one action on many Holdings, which runs as a job per Holding) and Transfers
// (Holdings copied or moved between libraries, #522). Each tab is a
// route of its own, with its quick filter beneath it.

import { useQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { LinkTab, LinkTabs } from "kumimono";

import { listBulkJobsOptions, listJobsOptions, listTransfersOptions } from "@/client/@tanstack/react-query.gen";
import { activeQuery } from "@/components/jobs/jobs";
import { activeStates } from "@/components/transfers/transfers";
import { useIsAdmin } from "@/lib/admin";

/** A tab is its own route's, whatever the route's filters. */
const exactly = { exact: true, includeSearch: false };

export function JobsSections() {
  const admin = useIsAdmin();
  const jobs = useQuery(listJobsOptions({ query: activeQuery })).data?.total;
  const bulk = useQuery({ ...listBulkJobsOptions({ query: { active: true, limit: 1 } }), enabled: admin }).data?.total;
  const transfers = useQuery({
    ...listTransfersOptions({ query: { state: [...activeStates], limit: 1 } }),
    enabled: admin,
  }).data?.total;
  if (!admin) return null;
  return (
    <LinkTabs label="Jobs">
      <LinkTab link={<Link to="/jobs" activeOptions={exactly} />} count={jobs || undefined}>
        Jobs
      </LinkTab>
      <LinkTab link={<Link to="/jobs/bulk" activeOptions={exactly} />} count={bulk || undefined}>
        Bulk jobs
      </LinkTab>
      <LinkTab link={<Link to="/jobs/transfers" activeOptions={exactly} />} count={transfers || undefined}>
        Transfers
      </LinkTab>
    </LinkTabs>
  );
}
