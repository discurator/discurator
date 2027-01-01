// The MCP server (`/api/mcp`): where it is, and how a client is told.

/** The MCP server's URL, on the origin the web app is served from. */
export function mcpUrl() {
  return `${window.location.origin}/api/mcp`;
}

/** The Claude Code command that adds the MCP server, signed in with `token`. */
export function claudeCommand(token: string) {
  return `claude mcp add --transport http discurator ${mcpUrl()} --header "Authorization: Bearer ${token}"`;
}

/** A generic MCP client's configuration for the server, signed in with `token`. */
export function mcpConfig(token: string) {
  return JSON.stringify(
    { mcpServers: { discurator: { type: "http", url: mcpUrl(), headers: { Authorization: `Bearer ${token}` } } } },
    null,
    2,
  );
}

/** What stands in for the User's token in setup they copy from the page. */
export const TOKEN_PLACEHOLDER = "<your token>";
