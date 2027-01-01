// Registering an Agent and what follows from it: the token, shown once with
// the steps to set the Agent up, a new token, renaming and deleting.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Button,
  CheckboxField,
  Code,
  CodeBlock,
  Confirm,
  CopyValue,
  Dialog,
  Field,
  Form,
  Notice,
  SegmentedControl,
  Text,
  TextField,
  TextLink,
  toast,
} from "kumimono";
import { useId, useState } from "react";

import type { Agent, AgentWithToken } from "@/client";
import {
  deleteAgentMutation,
  listAgentsOptions,
  regenerateAgentTokenMutation,
  registerAgentMutation,
  updateAgentMutation,
} from "@/client/@tanstack/react-query.gen";
import { ShownOnce } from "@/components/settings/token-reveal";
import { errorMessage } from "@/lib/format";
import { guide } from "@/lib/guide";

/** "Can rip · Doesn't host Media libraries". */
export function capabilities(agent: Pick<Agent, "can_rip" | "can_host_media_libraries">): string {
  return [
    agent.can_rip ? "Can rip" : "Doesn't rip",
    agent.can_host_media_libraries ? "Hosts Media libraries" : "Doesn't host Media libraries",
  ].join(" · ");
}

function useRefreshAgents() {
  const queryClient = useQueryClient();
  return () => queryClient.invalidateQueries({ queryKey: [{ _id: "listAgents" }] });
}

export function RegisterAgentDialog({
  open,
  onOpenChange,
  onRegistered,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** Once its token has been seen. */
  onRegistered: (agent: Agent) => void;
}) {
  const form = useId();
  const [name, setName] = useState("");
  const [canRip, setCanRip] = useState(true);
  const [canHost, setCanHost] = useState(false);
  const [registered, setRegistered] = useState<AgentWithToken>();
  const refresh = useRefreshAgents();
  const register = useMutation({
    ...registerAgentMutation(),
    onSuccess: (result) => {
      setRegistered(result);
      void refresh();
    },
  });
  const close = () => {
    onOpenChange(false);
    setTimeout(() => {
      setName("");
      setCanRip(true);
      setCanHost(false);
      setRegistered(undefined);
      register.reset();
    }, 200);
  };
  if (registered) {
    return (
      <TokenDialog
        result={registered}
        title={`${registered.agent.name} is registered`}
        open={open}
        onDone={() => {
          close();
          onRegistered(registered.agent);
        }}
      />
    );
  }
  return (
    <Dialog
      open={open}
      onOpenChange={(next) => !next && close()}
      title="Register an Agent"
      description="One for each machine that rips or holds Media libraries. You'll get its token next."
      action={
        <Button icon="add" variant="primary" type="submit" form={form} disabled={!name.trim()} busy={register.isPending}>
          Register Agent
        </Button>
      }
    >
      <Form
        id={form}
        onSubmit={() => {
          if (name.trim()) register.mutate({ body: { name, can_rip: canRip, can_host_media_libraries: canHost } });
        }}
      >
        <Field label="Name" error={register.isError ? errorMessage(register.error) : undefined}>
          <TextField
            value={name}
            maxLength={100}
            placeholder="kitchen"
            onValueChange={(value) => {
              register.reset();
              setName(value);
            }}
          />
        </Field>
        <CheckboxField
          label="Can rip"
          description="It has Drives to rip with."
          checked={canRip}
          onCheckedChange={setCanRip}
        />
        <CheckboxField
          label="Can host Media libraries"
          description="Media libraries can live on its machine, under the roots its configuration allows."
          checked={canHost}
          onCheckedChange={setCanHost}
        />
      </Form>
    </Dialog>
  );
}

/** The guide's pages on Agents. */
const agentGuide = `${guide}/agent`;

/**
 * The kinds of system there are packages for: how each installs the Agent once
 * it has the package repository, and the guide's part on adding that.
 */
const systems = {
  dnf: {
    label: "Fedora, RHEL",
    install: "sudo dnf install discurator-agent",
    repository: `${agentGuide}/install.html#fedora-and-enterprise-linux`,
  },
  apt: {
    label: "Debian, Ubuntu",
    install: "sudo apt install discurator-agent",
    repository: `${agentGuide}/install.html#debian-and-ubuntu`,
  },
};

type System = keyof typeof systems;

/** The token, once, with the steps that put it on the Agent's machine. Only Done closes it. */
function TokenDialog({
  result,
  title,
  open,
  onDone,
}: {
  result: AgentWithToken;
  title: string;
  open: boolean;
  onDone: () => void;
}) {
  const { agent, token } = result;
  const [system, setSystem] = useState<System>("dnf");
  const agents = useQuery(listAgentsOptions());
  const online = agents.data?.find((a) => a.id === agent.id)?.online ?? agent.online;
  return (
    <Dialog
      open={open}
      onOpenChange={(next) => !next && onDone()}
      title={title}
      description={capabilities(agent)}
      dismissible={false}
      cancel={false}
      action={
        <Button icon="check" variant="primary" onClick={onDone}>
          Done
        </Button>
      }
    >
      <ShownOnce>Copy the token now. It won't be shown again; if it's lost, issue a new one.</ShownOnce>
      <CopyValue label="Agent token" value={token} />
      <SegmentedControl
        label={`What ${agent.name} runs`}
        options={Object.entries(systems).map(([value, { label }]) => ({ value, label }))}
        value={system}
        onValueChange={(value) => setSystem(value as System)}
      />
      <CodeBlock label={`Set it up on ${agent.name}`} code={setupSteps(agent, system)} />
      <Text size="small" muted>
        {system} needs <TextLink href={systems[system].repository}>the Discurator package repository</TextLink> first,
        and a Media library root needs{" "}
        <TextLink href={`${agentGuide}/configure.html#library-roots-need-write-access`}>write access</TextLink> in a{" "}
        <Code>ReadWritePaths=</Code> drop-in.
      </Text>
      <Notice tone={online ? "success" : "neutral"}>
        {online ? `${agent.name} is connected` : `Waiting for ${agent.name} to connect…`}
      </Notice>
    </Dialog>
  );
}

function setupSteps(agent: Agent, system: System): string {
  const lines = [
    systems[system].install,
    "sudoedit /etc/discurator-agent/token        # paste the token",
    "sudoedit /etc/discurator-agent/config.toml",
    `#   server = "${window.location.origin}"`,
  ];
  if (agent.can_host_media_libraries) lines.push('#   allowed_library_roots = ["/srv/music"]');
  lines.push("sudo systemctl enable --now discurator-agent");
  return lines.join("\n");
}

type DialogProps = { agent: Agent; open: boolean; onClose: () => void };

/** Asks first, since the old token stops working at once. */
export function NewTokenDialog({ agent, open, onClose }: DialogProps) {
  const [result, setResult] = useState<AgentWithToken>();
  const refresh = useRefreshAgents();
  const regenerate = useMutation({
    ...regenerateAgentTokenMutation(),
    onSuccess: (next) => {
      setResult(next);
      void refresh();
    },
  });
  const close = () => {
    onClose();
    setTimeout(() => {
      setResult(undefined);
      regenerate.reset();
    }, 200);
  };
  if (result) {
    return <TokenDialog result={result} title={`${result.agent.name} has a new token`} open={open} onDone={close} />;
  }
  return (
    <Confirm
      actionIcon="token"
      danger
      open={open}
      onOpenChange={(next) => !next && close()}
      title={`Issue a new token for ${agent.name}?`}
      description={`Its current token stops working at once, and ${agent.name} disconnects until its configuration has the new one. This can't be undone.`}
      action="Issue new token"
      cancel="Cancel"
      busy={regenerate.isPending}
      notice={regenerate.isError ? <Notice tone="danger">{errorMessage(regenerate.error)}</Notice> : undefined}
      onConfirm={() => regenerate.mutate({ path: { id: agent.id } })}
    />
  );
}

export function RenameAgentDialog({ agent, open, onClose }: DialogProps) {
  const form = useId();
  const [name, setName] = useState<string>();
  const refresh = useRefreshAgents();
  const update = useMutation({
    ...updateAgentMutation(),
    onSuccess: () => {
      void refresh();
      close();
    },
  });
  const close = () => {
    onClose();
    setTimeout(() => {
      setName(undefined);
      update.reset();
    }, 200);
  };
  const value = name ?? agent.name;
  const ready = !!value.trim() && value !== agent.name;
  return (
    <Dialog
      open={open}
      onOpenChange={(next) => !next && close()}
      size="sm"
      title={`Rename ${agent.name}`}
      description="Its token and configuration stay as they are."
      action={
        <Button icon="edit" variant="primary" type="submit" form={form} disabled={!ready} busy={update.isPending}>
          Rename
        </Button>
      }
    >
      <Form id={form} onSubmit={() => ready && update.mutate({ path: { id: agent.id }, body: { name: value } })}>
        <Field label="Name" error={update.isError ? errorMessage(update.error) : undefined}>
          <TextField
            value={value}
            maxLength={100}
            onValueChange={(next) => {
              update.reset();
              setName(next);
            }}
          />
        </Field>
      </Form>
    </Dialog>
  );
}

export function DeleteAgentDialog({ agent, open, onClose, onDeleted }: DialogProps & { onDeleted: () => void }) {
  const refresh = useRefreshAgents();
  const remove = useMutation({
    ...deleteAgentMutation(),
    onSuccess: () => {
      toast.success(`Deleted ${agent.name}`);
      void refresh();
      onDeleted();
      close();
    },
  });
  const close = () => {
    onClose();
    setTimeout(() => remove.reset(), 200);
  };
  return (
    <Confirm
      open={open}
      onOpenChange={(next) => !next && close()}
      title={`Delete ${agent.name}?`}
      description="Its token stops working and it disconnects. Its Drives are forgotten; Rips made with them stay. This can't be undone."
      action="Delete Agent"
      cancel="Cancel"
      danger
      busy={remove.isPending}
      notice={remove.isError ? <Notice tone="danger">{errorMessage(remove.error)}</Notice> : undefined}
      onConfirm={() => remove.mutate({ path: { id: agent.id } })}
    />
  );
}
