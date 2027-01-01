import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { createFileRoute, Link, notFound, useNavigate } from "@tanstack/react-router";
import {
  Button,
  Card,
  Code,
  FieldGroup,
  ItemRow,
  ItemRows,
  MenuItem,
  MenuSeparator,
  MoreMenu,
  ObjectHeader,
  ObjectHeaderSkeleton,
  SwitchField,
  Text,
  useIsPhone,
} from "kumimono";
import { Disc3, FolderTree, Pencil, Plus, Settings, Trash2 } from "lucide-react";
import { useState } from "react";

import type { Agent, Drive, MediaLibrary } from "@/client";
import {
  listAgentDrivesOptions,
  listAgentsOptions,
  listMediaLibrariesOptions,
  updateAgentMutation,
} from "@/client/@tanstack/react-query.gen";
import { AdminNotice } from "@/components/admin-notice";
import { shortTime } from "@/components/jobs/jobs";
import { RootBadge } from "@/components/media-libraries/library";
import { DeleteAgentDialog, NewTokenDialog, RenameAgentDialog } from "@/components/settings/agent-dialogs";
import { AgentState, plural } from "@/components/settings/agents";
import { DriveRows } from "@/components/settings/drives";
import { usePageName } from "@/components/shell/page-slots";
import { ErrorAlert } from "@/components/states";
import { isAdminOnly, useIsAdmin } from "@/lib/admin";
import { day, errorMessage } from "@/lib/format";
import { useServerVersion, versionHint } from "@/lib/versions";

// An Agent: what it may do, the Drives it has and the Media libraries it
// hosts. Its Drives' and libraries' own settings open from here.
export const Route = createFileRoute("/_app/settings/agents/$id")({
  staticData: {
    title: "Agent",
    parent: { title: "Agents and Drives", to: "/settings/agents", parent: { title: "Settings", to: "/settings" } },
  },
  params: {
    parse: ({ id }) => {
      if (!/^\d+$/.test(id)) throw notFound();
      return { id };
    },
  },
  component: Page,
});

function Page() {
  const { id } = Route.useParams();
  const agents = useQuery(listAgentsOptions());
  const agent = agents.data?.find((one) => one.id === Number(id));
  usePageName(agent?.name);
  if (agents.isPending) return <ObjectHeaderSkeleton />;
  if (agents.isError) {
    return (
      <ErrorAlert title="Couldn't load the Agent" onRetry={() => void agents.refetch()}>
        {errorMessage(agents.error)}
      </ErrorAlert>
    );
  }
  if (!agent) return <ErrorAlert title="There's no such Agent">It may have been deleted.</ErrorAlert>;
  return <AgentPage key={id} agent={agent} />;
}

function AgentPage({ agent }: { agent: Agent }) {
  const admin = useIsAdmin();
  const drives = useQuery(listAgentDrivesOptions({ path: { id: agent.id } })).data;
  const libraries = useQuery(listMediaLibrariesOptions()).data?.filter((library) => library.agent_id === agent.id);
  return (
    <>
      <AgentHeader agent={agent} />
      {!admin && <AdminNotice />}
      <Card icon={Settings} title="Settings">
        <AgentSwitch
          agent={agent}
          name="enabled"
          label="Enabled"
          description={
            agent.enabled
              ? "It may connect to the server."
              : `The server refuses its token until ${admin ? "it is enabled" : "an Administrator enables it"} again.`
          }
        />
        <FieldGroup title="Features">
          <AgentSwitch agent={agent} name="can_rip" label="Rip discs" description="It has Drives to rip with." />
          <AgentSwitch
            agent={agent}
            name="can_host_media_libraries"
            label="Host Media libraries"
            description="Media libraries can live on its machine, under the folders its configuration allows."
          />
        </FieldGroup>
      </Card>
      {(agent.can_rip || !!drives?.length) && <DrivesCard agent={agent} drives={drives} admin={admin} />}
      {(agent.can_host_media_libraries || !!libraries?.length) && (
        <LibrariesCard agent={agent} libraries={libraries} admin={admin} />
      )}
    </>
  );
}

function AgentHeader({ agent }: { agent: Agent }) {
  const admin = useIsAdmin();
  const phone = useIsPhone();
  const navigate = useNavigate();
  const [dialog, setDialog] = useState<"rename" | "token" | "delete">();
  const closed = () => setDialog(undefined);
  const server = useServerVersion();
  const hint = versionHint(agent.agent_version, server);
  return (
    <>
      <ObjectHeader
        eyebrow="Agent"
        title={agent.name}
        mono
        summary={[
          <AgentState key="state" agent={agent} />,
          !agent.online && (agent.last_seen_at ? `Last seen ${shortTime(agent.last_seen_at)}` : "Never connected"),
          agent.agent_version
            ? `Version ${agent.agent_version}${hint ? `, ${hint} than the server (${server})` : ""}`
            : "Version not reported yet",
          `Token issued ${day(agent.token_created_at)}`,
        ]}
        actions={
          !admin ? undefined : phone ? (
            <>
              <Button icon={Pencil} onClick={() => setDialog("rename")}>
                Rename
              </Button>
              <MoreMenu>
                <MenuItem icon="token" danger onSelect={() => setDialog("token")}>
                  New token
                </MenuItem>
                <MenuSeparator />
                <MenuItem icon={Trash2} danger onSelect={() => setDialog("delete")}>
                  Delete Agent
                </MenuItem>
              </MoreMenu>
            </>
          ) : (
            <>
              <Button icon={Pencil} onClick={() => setDialog("rename")}>
                Rename
              </Button>
              <Button variant="danger-subtle" icon="token" onClick={() => setDialog("token")}>
                New token
              </Button>
              <Button variant="danger-subtle" icon={Trash2} onClick={() => setDialog("delete")}>
                Delete
              </Button>
            </>
          )
        }
      />
      {admin && (
        <>
          <RenameAgentDialog agent={agent} open={dialog === "rename"} onClose={closed} />
          <NewTokenDialog agent={agent} open={dialog === "token"} onClose={closed} />
          <DeleteAgentDialog
            agent={agent}
            open={dialog === "delete"}
            onClose={closed}
            onDeleted={() => void navigate({ to: "/settings/agents" })}
          />
        </>
      )}
    </>
  );
}

/** One of an Agent's switches, saved at once, or whether it's on for a User who isn't an Administrator. */
function AgentSwitch({
  agent,
  name,
  label,
  description,
}: {
  agent: Agent;
  name: "can_rip" | "can_host_media_libraries" | "enabled";
  label: string;
  description?: string;
}) {
  const admin = useIsAdmin();
  const queryClient = useQueryClient();
  const update = useMutation({
    ...updateAgentMutation(),
    // Awaited, so the switch stays where it was put until the list says so too.
    onSettled: () => queryClient.invalidateQueries({ queryKey: [{ _id: "listAgents" }] }),
  });
  return (
    <SwitchField
      label={label}
      description={description}
      checked={agent[name]}
      readOnly={!admin}
      error={
        update.isError && !isAdminOnly(update.error)
          ? `Couldn't change ${agent.name}. ${errorMessage(update.error)}`
          : undefined
      }
      onCheckedChange={(on) => update.mutateAsync({ path: { id: agent.id }, body: { [name]: on } }).catch(() => {})}
    />
  );
}

function DrivesCard({ agent, drives, admin }: { agent: Agent; drives: Drive[] | undefined; admin: boolean }) {
  return (
    <Card icon={Disc3} title="Drives" flush={!!drives?.length}>
      {drives?.length ? (
        <DriveRows label={`${agent.name}'s Drives`} drives={drives} editable={admin} />
      ) : (
        <Text muted>
          {agent.online || agent.last_seen_at
            ? "It hasn't reported any Drives."
            : `Its Drives show here once ${agent.name} connects.`}
        </Text>
      )}
    </Card>
  );
}

/** The Media libraries it has, and where its configuration allows more. */
function LibrariesCard({
  agent,
  libraries,
  admin,
}: {
  agent: Agent;
  libraries: MediaLibrary[] | undefined;
  admin: boolean;
}) {
  const roots = agent.allowed_library_roots;
  return (
    <Card
      icon={FolderTree}
      title="Media libraries"
      flush={!!libraries?.length}
      actions={
        admin && agent.can_host_media_libraries ? (
          <Button size="sm" icon={Plus} link={<Link to="/settings/media-libraries/new" />}>
            New Media library
          </Button>
        ) : undefined
      }
      footer={
        roots == null ? (
          `${agent.name} hasn't said where it allows Media libraries yet: it does once it connects.`
        ) : roots.length === 0 ? (
          <>
            Its configuration allows none: add <Code>allowed_library_roots</Code> to it.
          </>
        ) : (
          <>
            Its configuration allows them under{" "}
            {roots.map((root, i) => [i > 0 && ", ", <Code key={root}>{root}</Code>])}.
          </>
        )
      }
    >
      {libraries?.length ? (
        <ItemRows label={`${agent.name}'s Media libraries`}>
          {libraries.map((library) => (
            <ItemRow
              key={library.id}
              icon={FolderTree}
              title={library.name}
              badges={<RootBadge library={library} />}
              description={<Code>{library.root_path}</Code>}
              detail={plural(library.holding_count, "Holding")}
              action={
                admin
                  ? {
                      label: "Settings",
                      icon: "settings",
                      link: <Link to="/settings/media-libraries/$id" params={{ id: String(library.id) }} />,
                    }
                  : undefined
              }
            />
          ))}
        </ItemRows>
      ) : (
        <Text muted>It hosts none yet.</Text>
      )}
    </Card>
  );
}
