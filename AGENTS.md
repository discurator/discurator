# AGENTS.md

@private/AGENTS.md

The line above imports the maintainers' own part, about their forge, CI and releases. If your tool
doesn't follow such imports, read `private/AGENTS.md` yourself, if it exists. The public repository
doesn't have it, and nothing here depends on it.

## What this is

Discurator is a self-hosted CD collection tracker and media library. `README.md` has the overview and the whole layout. In short:

- `crates/`: a Cargo workspace. `server` is the API and the catalogue, `agent` rips the CDs and works on the files, `drive` is the ripping engine, and `protocol` is what the server and the Agents say to each other. The toolchain is pinned in `rust-toolchain.toml`, so rustup installs it on first use.
- `web/`: the web app, in React and TypeScript, with an API client generated from the server's OpenAPI document.
- `packaging/`: the Agent's RPM and DEB. `Dockerfile` and `deploy/`: the server's image, and the files to run it with.
- `docs/guide/`: the docs site, for whoever runs Discurator or uses it. `docs/agents/`: how to work on the code.
- `scripts/`: development scripts, with their tests.

Comments in the code cite decisions ("ADR" and a number) and issues ("#" and a number). They are in the project's private records, so don't look for them on GitHub. The comment itself says what matters.

## Before you change something

Read the page for it first. `docs/agents/rewrite.md` and `docs/agents/web.md` are indexes with one file per topic: read the files your change is about, and write about the change in the same file.

| Before changing | Read | It covers |
|---|---|---|
| `crates/` | `docs/agents/rewrite.md` | the dev database, regenerating sqlx's query data, migrations, and the server's conventions |
| the Agent's configuration, or `packaging/` | `docs/agents/agent.md` | the config file, the systemd unit, and building the RPM and the DEB |
| `web/` | `docs/agents/web.md` | the dev server, regenerating the API client, and the smoke test |
| a screen, or an icon | `docs/agents/web-design.md` | which design choices are settled, and what each icon means |
| `Dockerfile` | `docs/agents/image.md` | building, checking and running the image |
| `docs/guide/` | `docs/agents/rewrite/docs-site.md` | building the site, its look and its pictures |

**Keep the guide true.** Administrators follow `docs/guide/` as written: compose, signing in, installing Agents, backups, upgrading. A change to the image, the server's settings or the Agent's packaging changes the guide in the same pull request.

## Checks

Keep these passing for the parts you change:

```bash
# crates/
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# web/
npm --prefix web run build
npm --prefix web run lint
npm --prefix web run test:smoke

# scripts/ and docs/
python3 -m pytest scripts/tests
docs/build.sh
```

The server's tests need PostgreSQL (`docs/agents/rewrite/dev-database.md`), and the smoke test a running server (`docs/agents/web/checks.md`). Add tests for what you fix or add, and try the change against a running server as well as the suite.

## The API

Other programs are built against a released server's API, so a change has to keep working for them. `docs/agents/rewrite/openapi.md` has the rules in full:

- **Only add.** Removing or renaming a field, changing its type or meaning, or requiring something new breaks clients. That waits for a major release, so agree on it in an issue first.
- **Deprecate before removing,** and say what to use instead.
- **A new feature adds its capability** to `GET /api/version`, so that a client can tell whether the server has it.
- **Regenerate what is generated:** the OpenAPI document after a change to a route or its types, then the web app's client from it. Commit both with the change.

## Words

- `GLOSSARY.md` holds the project's language. Use its terms in names, messages, the UI and the docs, written as it says at its top, and avoid the words it says to avoid. Add to it when a new term settles.
- Someone who uses the server is a "User", and several of them can be a "User group". In the UI and the docs, never call them a "person" or "people".

## Contributing

The repository on GitHub is a published view of Discurator: one snapshot commit per release, and nothing in between. Development happens in a private repository.

- **To contribute,** open an issue or a pull request on GitHub. Start from `main`, keep to one change, and start a bigger one as an issue.
- **A pull request isn't merged there,** because the next snapshot would replace it. An accepted one is applied upstream with you credited as its author, and comes back in the next release.
- **Read `CONTRIBUTING.md` first.** Its AI policy says which models and reasoning efforts are accepted, and every issue and pull request says what wrote it.
- **Leave `CHANGELOG.md` and the version alone:** the release writes them.
