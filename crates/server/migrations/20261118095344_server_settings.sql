-- Server settings (#460): what an Admin changes for the whole server in the
-- web app or on the command line, as one row with a typed column each, so a
-- later setting is a new column.
CREATE TABLE server_settings (
    one boolean PRIMARY KEY DEFAULT true CONSTRAINT server_settings_one CHECK (one),
    -- Whether the MCP server (`/api/mcp`) answers.
    mcp_enabled boolean NOT NULL DEFAULT false,
    -- Whether the MCP server offers `api_request`, which makes any REST call.
    mcp_raw_api boolean NOT NULL DEFAULT false
);
INSERT INTO server_settings DEFAULT VALUES;
