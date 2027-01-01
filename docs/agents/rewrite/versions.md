# Versions

Everything in `crates/` shares the workspace version in the root `Cargo.toml`. It is never derived from git tags, because those before 1.0.0 are the old app's `0.x` releases.

- **During development** it is a `-dev` version of the next release: such as `1.1.0-dev` after 1.0.0, set on `dev` once the release is back-merged.
- **Builds made by CI** carry the commit too. `packaging/version.sh` prints it in each spelling: `1.0.0-dev.<commits>+g<hash>` for `--version`, `/healthz` and the agent's `hello` (`DISCURATOR_VERSION` at build time); `rpm` for the agent's package (`1.0.0~dev.<commits>.g<hash>`); `tag` for the image's tags (`1.0.0-dev.<commits>.g<hash>`, since image tags can't hold a `+`).
- **A plain `cargo build`** has no `DISCURATOR_VERSION` and reports `1.0.0-dev`.
- **A release** sets the workspace version to the plain version (`1.0.0`), which every spelling prints as is.
- **`GET /api/version`** (`routes/version.rs`) answers without signing in: `version` as `/healthz` has it, `api_version` (the crate's version, `CARGO_PKG_VERSION`, without the count and hash: the API's version), and the Capabilities (`capabilities.rs`). Adding a Capability: `docs/agents/rewrite/openapi.md`, The contract.
