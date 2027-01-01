import { useQueries, useQuery } from "@tanstack/react-query";
import { createFileRoute, Link, redirect, useNavigate } from "@tanstack/react-router";
import { Button, ItemRow, ItemRows, SectionHeading } from "kumimono";
import { Plus, Server } from "lucide-react";
import { useState } from "react";

import type { Agent, Drive, MediaLibrary } from "@/client";
import {
  listAgentDrivesOptions,
  listAgentsOptions,
  listMediaLibrariesOptions,
} from "@/client/@tanstack/react-query.gen";
import { AdminNotice } from "@/components/admin-notice";
import { shortTime } from "@/components/jobs/jobs";
import { RegisterAgentDialog } from "@/components/settings/agent-dialogs";
import { AgentState, plural } from "@/components/settings/agents";
import { DriveOffsetsCard } from "@/components/settings/drive-offsets";
import { EmptyState, ErrorAlert, RowsSkeleton } from "@/components/states";
import { useIsAdmin } from "@/lib/admin";
import { errorMessage } from "@/lib/format";
import { useServerVersion, versionHint } from "@/lib/versions";

export const Route = createFileRoute("/_app/settings/agents/")({
  // An Agent had a row here, not a page, until 1.8.
  beforeLoad: ({ location }) => {
    const agent = Number((location.search as { agent?: unknown }).agent);
    if (Number.isInteger(agent) && agent > 0) {
      throw redirect({ to: "/settings/agents/$id", params: { id: String(agent) }, replace: true });
    }
  },
  component: Page,
});

function Page() {
  const navigate = useNavigate();
  const agents = useQuery(listAgentsOptions());
  const libraries = useQuery(listMediaLibrariesOptions());
  const drives = useQueries({
    queries: (agents.data ?? []).map((agent) => listAgentDrivesOptions({ path: { id: agent.id } })),
  });
  const [registering, setRegistering] = useState(false);
  const admin = useIsAdmin();
  const register = admin && (
    <Button icon={Plus} onClick={() => setRegistering(true)}>
      Register Agent
    </Button>
  );
  return (
    <>
      <SectionHeading
        title="Agents"
        description="Programs on your ripping and library machines that do the disc and file work."
        actions={agents.data?.length && register ? register : undefined}
      />
      {!admin && <AdminNotice />}
      {agents.isPending ? (
        <RowsSkeleton rows={3} />
      ) : agents.isError ? (
        <ErrorAlert title="Couldn't load the Agents" onRetry={() => void agents.refetch()}>
          {errorMessage(agents.error)}
        </ErrorAlert>
      ) : agents.data.length === 0 ? (
        <EmptyState icon={Server} title="No Agents yet" actions={register || undefined}>
          {admin
            ? "Register one for each machine that rips CDs or holds a Media library, then install the Agent there with its token."
            : "An Administrator registers one for each machine that rips CDs or holds a Media library."}
        </EmptyState>
      ) : (
        <ItemRows label="Agents">
          {agents.data.map((agent, i) => (
            <AgentRow
              key={agent.id}
              agent={agent}
              drives={drives[i]?.data}
              libraries={libraries.data?.filter((library) => library.agent_id === agent.id)}
            />
          ))}
        </ItemRows>
      )}
      <DriveOffsetsCard admin={admin} />
      {admin && (
        <RegisterAgentDialog
          open={registering}
          onOpenChange={setRegistering}
          onRegistered={(agent) => void navigate({ to: "/settings/agents/$id", params: { id: String(agent.id) } })}
        />
      )}
    </>
  );
}

function AgentRow({
  agent,
  drives,
  libraries,
}: {
  agent: Agent;
  drives: Drive[] | undefined;
  libraries: MediaLibrary[] | undefined;
}) {
  const hint = versionHint(agent.agent_version, useServerVersion());
  const facts = [
    !agent.online && (agent.last_seen_at ? `Last seen ${shortTime(agent.last_seen_at)}` : "Never connected"),
    drives?.length && plural(drives.length, "Drive"),
    libraries?.length && plural(libraries.length, "Media library", "Media libraries"),
    agent.agent_version && `Version ${agent.agent_version}${hint ? ` (${hint} than the server)` : ""}`,
  ];
  return (
    <ItemRow
      icon={Server}
      title={agent.name}
      mono
      description={facts.filter(Boolean).join(" · ")}
      status={<AgentState agent={agent} />}
      link={<Link to="/settings/agents/$id" params={{ id: String(agent.id) }} />}
    />
  );
}
