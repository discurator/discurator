# Server settings

What an Administrator changes for the whole server, kept in the database rather than the configuration (`config.rs`), so a change needs no restart and no change to the deployment. Configuration is for what the deployment decides (addresses, secrets, the OIDC provider). A server setting is for what an Administrator decides while it runs.

- **Storage.** One row of `server_settings` (`one boolean PRIMARY KEY CHECK (one)`, inserted by the migration), with a typed column per setting and its default. A new setting is a new column with a default, and a field on `settings::ServerSettings`, which `get` and `put` read and write. Today:
  - `mcp_enabled`: whether the MCP server (`/api/mcp`) answers;
  - `mcp_raw_api`: whether it offers `api_request`.
- **API** (`routes/settings.rs`, tag `settings`). `GET /api/settings` (`getSettings`) is open to every User, so a page can show everyone the state. `PUT /api/settings` (`putSettings`) takes the whole object (`deny_unknown_fields`, every field required) and is Administrator-only (`auth::Admin`, in `tests/admins.rs`). A PUT that changes something logs it and publishes `settings_changed`, which the web app's `invalidations.ts` turns into a refetch of `getSettings`. A PUT that changes nothing publishes nothing.
- **No cache.** Whatever depends on a setting reads the row when it needs it (`settings::get`, one row by its primary key), so a change takes effect at the next request, whether it came from the API or the command line. The command line works on the database without the server's bus, so open pages don't hear about its changes until they refetch.
- **Command line** (`admin.rs`), on the database like `users promote`:

  ```bash
  discurator-server settings show
  discurator-server settings mcp on|off
  discurator-server settings mcp raw-api on|off
  ```

  Each prints the settings after it, and `Nothing changed.` when they already were.
