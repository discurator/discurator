import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import {
  Badge,
  Button,
  CheckboxGroup,
  Code,
  Confirm,
  CopyValue,
  Dialog,
  Field,
  Form,
  ItemRow,
  ItemRows,
  Notice,
  SectionHeading,
  TextField,
  Time,
  toast,
  ToneText,
  VisuallyHidden,
} from "kumimono";
import { Laptop, Plus, Ticket } from "lucide-react";
import { useId, useState } from "react";

import type { PersonalToken, PersonalTokenWithToken } from "@/client";
import {
  createPersonalTokenMutation,
  getSettingsOptions,
  listPersonalTokensOptions,
  listPersonalTokensQueryKey,
  revokePersonalTokenMutation,
} from "@/client/@tanstack/react-query.gen";
import { ShownOnce } from "@/components/settings/token-reveal";
import { EmptyState, ErrorAlert, RowsSkeleton } from "@/components/states";
import { day, errorMessage } from "@/lib/format";
import { claudeCommand } from "@/lib/mcp";

export const Route = createFileRoute("/_app/settings/tokens")({
  component: Page,
});

function Page() {
  const tokens = useQuery(listPersonalTokensOptions());
  const [creating, setCreating] = useState(false);
  // The token stays while the confirm closes, so its words don't change.
  const [revoking, setRevoking] = useState<PersonalToken>();
  const [asking, setAsking] = useState(false);
  const revoke = (token: PersonalToken) => {
    setRevoking(token);
    setAsking(true);
  };
  const personal = tokens.data?.filter((token) => token.kind === "personal") ?? [];
  const devices = tokens.data?.filter((token) => token.kind === "device") ?? [];
  const newToken = (
    <Button icon={Plus} onClick={() => setCreating(true)}>
      New token
    </Button>
  );
  return (
    <>
      <SectionHeading
        title="API tokens"
        description="For scripts, apps and AI agents that use Discurator as you. Each works until you revoke it."
        actions={personal.length ? newToken : undefined}
      />
      {tokens.isPending ? (
        <RowsSkeleton rows={3} />
      ) : tokens.isError ? (
        <ErrorAlert title="Couldn't load your API tokens" onRetry={() => void tokens.refetch()}>
          {errorMessage(tokens.error)}
        </ErrorAlert>
      ) : personal.length === 0 ? (
        <EmptyState icon={Ticket} title="No API tokens" actions={newToken}>
          Create one for each script or app, so each can be revoked on its own.
        </EmptyState>
      ) : (
        <TokenList label="API tokens" tokens={personal} onRevoke={revoke} />
      )}
      {devices.length > 0 && (
        <>
          <SectionHeading
            title="Devices"
            description="The Mac app on each Mac you've signed in to it on, with a Device token of its own. Revoking one signs that Mac out."
          />
          <TokenList label="Devices" tokens={devices} onRevoke={revoke} />
        </>
      )}
      <CreateTokenDialog open={creating} onOpenChange={setCreating} />
      {revoking && <RevokeTokenDialog token={revoking} open={asking} onClose={() => setAsking(false)} />}
    </>
  );
}

function TokenList({
  label,
  tokens,
  onRevoke,
}: {
  label: string;
  tokens: PersonalToken[];
  onRevoke: (token: PersonalToken) => void;
}) {
  return (
    <ItemRows label={label}>
      {tokens.map((token) => (
        <ItemRow
          key={token.id}
          icon={token.kind === "device" ? Laptop : undefined}
          title={token.name}
          badges={token.kind === "device" ? <Badge>Device token</Badge> : <ScopeBadges token={token} />}
          description={
            <>
              {token.kind === "device" ? "Signed in" : "Made"} {day(token.created_at)} ·{" "}
              {token.last_used_at ? (
                <>
                  used <Time value={token.last_used_at} display="relative" />
                </>
              ) : (
                "never used"
              )}
            </>
          }
          onRemove={() => onRevoke(token)}
          removeLabel="Revoke"
          removeIcon="revoke"
        />
      ))}
    </ItemRows>
  );
}

/** A token's Token scopes, as badges: API, MCP, Read-only. */
function ScopeBadges({ token }: { token: PersonalToken }) {
  return (
    <>
      <VisuallyHidden>Scopes:</VisuallyHidden>
      {token.api && <Badge>API</Badge>}
      {token.mcp && <Badge>MCP</Badge>}
      {token.read_only && <Badge>Read-only</Badge>}
    </>
  );
}

type Scope = "api" | "mcp" | "read_only";

/** What a new token starts with: the REST API, as tokens were before scopes. */
const defaultScopes: Scope[] = ["api"];

function CreateTokenDialog({ open, onOpenChange }: { open: boolean; onOpenChange: (open: boolean) => void }) {
  const form = useId();
  const [name, setName] = useState("");
  const [scopes, setScopes] = useState<readonly string[]>(defaultScopes);
  const settings = useQuery({ ...getSettingsOptions(), enabled: open });
  const may = (scope: Scope) => scopes.includes(scope);
  const noScope = !may("api") && !may("mcp");
  const [made, setMade] = useState<PersonalTokenWithToken>();
  const queryClient = useQueryClient();
  const create = useMutation({
    ...createPersonalTokenMutation(),
    onSuccess: (result) => {
      setMade(result);
      void queryClient.invalidateQueries({ queryKey: listPersonalTokensQueryKey() });
    },
  });
  const close = (next: boolean) => {
    if (next) return;
    onOpenChange(false);
    // After the closing animation, so the token doesn't flash away.
    setTimeout(() => {
      setName("");
      setScopes(defaultScopes);
      setMade(undefined);
      create.reset();
    }, 200);
  };
  const ready = !!name.trim() && !noScope;

  if (made) {
    return (
      // Only Done closes it: the token can't be shown again.
      <Dialog
        open={open}
        onOpenChange={close}
        title={`“${made.personal_token.name}” is ready`}
        description={
          <>
            Send it as <Code>Authorization: Bearer …</Code> with each request.
          </>
        }
        dismissible={false}
        cancel={false}
        action={
          <Button icon="check" variant="primary" onClick={() => close(false)}>
            Done
          </Button>
        }
      >
        <ShownOnce>Copy the token now. It won't be shown again; if it's lost, revoke it and create another.</ShownOnce>
        <CopyValue label="API token" value={made.token} />
        {made.personal_token.mcp && <CopyValue label="Add it to Claude Code" value={claudeCommand(made.token)} />}
      </Dialog>
    );
  }
  return (
    <Dialog
      open={open}
      onOpenChange={close}
      title="New API token"
      description="Within its scopes it can do anything you can, until you revoke it."
      action={
        <Button icon="add" variant="primary" type="submit" form={form} disabled={!ready} busy={create.isPending}>
          Create token
        </Button>
      }
    >
      <Form
        id={form}
        onSubmit={() => {
          if (ready) {
            create.mutate({ body: { name, api: may("api"), mcp: may("mcp"), read_only: may("read_only") } });
          }
        }}
      >
        <Field label="What is it for?" error={create.isError ? errorMessage(create.error) : undefined}>
          <TextField
            value={name}
            maxLength={100}
            placeholder="Backup script"
            onValueChange={(value) => {
              create.reset();
              setName(value);
            }}
          />
        </Field>
        <CheckboxGroup
          label="What may it use?"
          value={scopes}
          onValueChange={setScopes}
          options={[
            { value: "api", label: "API", description: "The REST API, for scripts and other apps." },
            {
              value: "mcp",
              label: "MCP",
              description: (
                <>
                  The MCP server, for AI agents such as Claude Code.
                  {settings.data && !settings.data.mcp_enabled && (
                    <>
                      {" "}
                      <ToneText tone="warning">
                        An Administrator has turned the MCP server off for now. The token works once it's on.
                      </ToneText>
                    </>
                  )}
                </>
              ),
            },
            {
              value: "read_only",
              label: "Read-only",
              description: "It may look at anything you can, and change nothing.",
            },
          ]}
          error={noScope ? "Choose API, MCP or both." : undefined}
          live
        />
      </Form>
    </Dialog>
  );
}

function RevokeTokenDialog({ token, open, onClose }: { token: PersonalToken; open: boolean; onClose: () => void }) {
  const queryClient = useQueryClient();
  const revoke = useMutation({
    ...revokePersonalTokenMutation(),
    onSuccess: () => {
      toast.success(`Revoked “${token.name}”`);
      onClose();
    },
    onSettled: () => queryClient.invalidateQueries({ queryKey: listPersonalTokensQueryKey() }),
  });
  return (
    <Confirm
      open={open}
      onOpenChange={(next) => {
        if (next) return;
        onClose();
        revoke.reset();
      }}
      title={`Revoke “${token.name}”?`}
      description={
        token.kind === "device"
          ? "That Mac is signed out at once. Sign in to the Mac app there again to go on using it. This can't be undone."
          : "Anything using it is refused from now on. This can't be undone; create a new token if it's still needed."
      }
      action="Revoke token"
      cancel="Cancel"
      danger
      busy={revoke.isPending}
      notice={revoke.isError ? <Notice tone="danger">{errorMessage(revoke.error)}</Notice> : undefined}
      onConfirm={() => revoke.mutate({ path: { id: token.id } })}
    />
  );
}
