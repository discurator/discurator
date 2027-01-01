import { useQuery } from "@tanstack/react-query";
import { createFileRoute, Link } from "@tanstack/react-router";
import { Badge, Button, Grid, ListPage } from "kumimono";
import { Disc3, Server } from "lucide-react";

import { copySummaryOptions } from "@/client/@tanstack/react-query.gen";
import { verdicts } from "@/components/catalogue/verdicts";
import { DriveCard } from "@/components/ripping/drive-card";
import { useRipping, useRipTasks } from "@/components/ripping/sessions";
import { PageActions } from "@/components/shell/page-slots";
import { SummaryLine } from "@/components/shell/summary-line";
import { EmptyState, ErrorAlert, RowsSkeleton } from "@/components/states";
import { errorMessage, formatNumber } from "@/lib/format";

export const Route = createFileRoute("/_app/ripping")({
  staticData: { title: "Ripping" },
  component: Page,
});

function plural(n: number, one: string, many = `${one}s`): string {
  return `${formatNumber(n)} ${n === 1 ? one : many}`;
}

function Page() {
  const ripping = useRipping();
  const tasks = useRipTasks();
  const suspect = useQuery(copySummaryOptions()).data?.rip_states.suspect;
  // One that its offline Agent last saw unplugged doesn't show.
  const cards = ripping.groups.flatMap(({ agent, drives }) =>
    [...drives]
      .filter((drive) => agent.online || drive.present)
      // Oldest first, so one that's plugged in or out leaves the others where they are.
      .sort((a, b) => a.id - b.id)
      .map((drive) => (
        <DriveCard
          key={drive.id}
          agent={agent}
          drive={drive}
          session={ripping.byDrive.get(drive.id)}
          libraries={ripping.libraries}
        />
      )),
  );
  const busy = tasks.filter((t) => t.state === "running").length;

  return (
    <ListPage>
      <SummaryLine items={[busy === 0 ? "No Drive ripping" : `${plural(busy, "Drive")} busy`]} />
      <PageActions>
        <Button icon={verdicts.suspect.icon} link={<Link to="/browse" search={{ rip: ["suspect"] }} />}>
          Suspect Rips
          {suspect != null && suspect > 0 && (
            <Badge tone="warning" size="sm">
              {formatNumber(suspect)}
            </Badge>
          )}
        </Button>
      </PageActions>
      {ripping.failed ? (
        <ErrorAlert title="Couldn't load the Drives" onRetry={() => void ripping.failed?.refetch()}>
          {errorMessage(ripping.failed.error)}
        </ErrorAlert>
      ) : ripping.pending ? (
        <RowsSkeleton rows={4} />
      ) : cards.length === 0 ? (
        <EmptyState
          icon={Disc3}
          title="No Drives yet"
          actions={<Button icon={Server} link={<Link to="/settings/agents" />}>Agents and Drives</Button>}
        >
          Run an Agent that can rip on a machine with a Drive, and its Drives show here, one card each.
        </EmptyState>
      ) : (
        <Grid size="lg">{cards}</Grid>
      )}
    </ListPage>
  );
}
