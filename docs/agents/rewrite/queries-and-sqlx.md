# Queries and `.sqlx/`

- Write queries with sqlx's macros (`query!`, `query_as!`, `query_scalar!`): they are type-checked when they compile.
- Builds are offline: `.cargo/config.toml` sets `SQLX_OFFLINE`, so the macros check against the checked-in `.sqlx/` data and never connect.
- After adding or changing a query or a migration, regenerate that data against a migrated dev database and commit `.sqlx/` with the change:

  ```bash
  sqlx migrate run --source crates/server/migrations
  cargo sqlx prepare --workspace -- --all-targets
  ```

  `sqlx-cli` comes from `cargo install sqlx-cli --no-default-features --features postgres,rustls --locked`.
- A build that fails with "no cached data for this query" means `.sqlx/` is out of date.
- CI doesn't check `.sqlx/` for staleness. The tests run every query against a migrated database, so staleness shows up as a failing test.
