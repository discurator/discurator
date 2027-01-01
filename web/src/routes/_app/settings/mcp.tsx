// Settings › MCP server (#465): whether the server answers MCP clients, and
// how to connect one. Every User sees it; only an Administrator changes the
// switches (`PUT /api/settings`), and the page follows `settings_changed`.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { createFileRoute, Link } from "@tanstack/react-router";
import { Card, CodeBlock, CopyValue, SectionHeading, Strong, SwitchField, Text, TextLink } from "kumimono";
import { Bot, Settings } from "lucide-react";

import type { ServerSettings } from "@/client";
import { getSettingsOptions, getSettingsQueryKey, putSettingsMutation } from "@/client/@tanstack/react-query.gen";
import { AdminNotice } from "@/components/admin-notice";
import { ErrorAlert, RowsSkeleton } from "@/components/states";
import { isAdminOnly, useIsAdmin } from "@/lib/admin";
import { errorMessage } from "@/lib/format";
import { claudeCommand, mcpConfig, mcpUrl, TOKEN_PLACEHOLDER } from "@/lib/mcp";

export const Route = createFileRoute("/_app/settings/mcp")({
  component: Page,
});

function Page() {
  const settings = useQuery(getSettingsOptions());
  const admin = useIsAdmin();
  return (
    <>
      <SectionHeading
        title="MCP server"
        description="For AI agents and other MCP clients, such as Claude Code: tools for searching, reading and changing the collection, as the User whose token they sign in with."
      />
      {!admin && (
        <AdminNotice>
          <Strong>Only an Administrator can turn the MCP server on or off.</Strong> You can connect a client while it's on.
        </AdminNotice>
      )}
      {settings.isPending ? (
        <RowsSkeleton rows={2} />
      ) : settings.isError ? (
        <ErrorAlert title="Couldn't load the server's settings" onRetry={() => void settings.refetch()}>
          {errorMessage(settings.error)}
        </ErrorAlert>
      ) : (
        <Card icon={Settings} title="Settings" level={3}>
          <Switch
            name="mcp_enabled"
            label="MCP server"
            description="Answers MCP clients at the URL below. Off, it refuses them; their tokens work again once it's on."
            settings={settings.data}
            admin={admin}
          />
          <Switch
            name="mcp_raw_api"
            label="Allow raw API calls"
            description="Offers api_request, which makes any REST API call, to tokens with both the API and MCP scopes. For testing."
            settings={settings.data}
            admin={admin}
          />
        </Card>
      )}
      <Card
        icon={Bot}
        title="Connecting a client"
        level={3}
        description={
          <>
            A client signs in with an API token that has the MCP scope: make one in{" "}
            <TextLink link={<Link to="/settings/tokens" />}>API tokens</TextLink>, and put it in place of{" "}
            {TOKEN_PLACEHOLDER} below. Tick Read-only there for an agent that should only look.
          </>
        }
      >
        <CopyValue label="MCP server URL" value={mcpUrl()} />
        <CopyValue label="Claude Code" value={claudeCommand(TOKEN_PLACEHOLDER)} />
        <CodeBlock label="Other clients (JSON configuration)" code={mcpConfig(TOKEN_PLACEHOLDER)} />
        <Text size="small" muted>
          claude.ai's web connectors can't connect yet: they sign in with OAuth, which Discurator doesn't offer.
        </Text>
      </Card>
    </>
  );
}

/** One of the server's switches, saved at once, or whether it's on for a User who isn't an Administrator. */
function Switch({
  name,
  label,
  description,
  settings,
  admin,
}: {
  name: keyof ServerSettings;
  label: string;
  description: string;
  settings: ServerSettings;
  admin: boolean;
}) {
  const queryClient = useQueryClient();
  const save = useMutation({
    ...putSettingsMutation(),
    onSuccess: (saved) => queryClient.setQueryData(getSettingsQueryKey(), saved),
    onSettled: () => queryClient.invalidateQueries({ queryKey: getSettingsQueryKey() }),
  });
  return (
    <SwitchField
      label={label}
      description={description}
      checked={settings[name]}
      readOnly={!admin}
      error={
        save.isError && !isAdminOnly(save.error)
          ? `Couldn't change it. ${errorMessage(save.error)}`
          : undefined
      }
      onCheckedChange={(on) => {
        // `PUT` takes every setting, so the other one goes as it is by now.
        const now = queryClient.getQueryData<ServerSettings>(getSettingsQueryKey()) ?? settings;
        return save.mutateAsync({ body: { ...now, [name]: on } }).catch(() => {});
      }}
    />
  );
}
