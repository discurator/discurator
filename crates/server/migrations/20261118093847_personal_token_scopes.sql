-- Token scopes (ADR 0008, #459): what a personal API token may be used for,
-- chosen when it is made and never changed after.

-- `api`: the REST API. `mcp`: the MCP server (`/api/mcp`). A token has one
-- or both. `read_only`: on top of either, it may only read. Tokens made
-- before scopes existed become API-only, so none gains MCP without its User
-- choosing it.
ALTER TABLE personal_tokens
    ADD COLUMN api boolean NOT NULL DEFAULT true,
    ADD COLUMN mcp boolean NOT NULL DEFAULT false,
    ADD COLUMN read_only boolean NOT NULL DEFAULT false,
    ADD CONSTRAINT personal_tokens_scope CHECK (api OR mcp);
