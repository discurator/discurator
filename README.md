# Discurator

Discurator keeps track of a CD collection and the music files ripped from it, on a server of your own. It knows which CDs you own and who owns them, where each one is and what condition it's in, and whether a good rip of it exists and where. It can rip the CDs itself, check every rip against AccurateRip and CTDB, and keep a library's files and tags in order.

**[Install it](#install-it)** · **[The docs](https://docs.discurator.org/)** · **[Contributing](#status-and-contributing)**

## What it does

- **Your collection, as it is.** Each Release, an edition of an album, comes from MusicBrainz or Discogs. Each Copy is one that somebody owns, with where it is, its Condition, the Discs it's missing, and Photos of it. Each User keeps their own Collections, and chooses what the rest of the household may see or change.
- **A sign-in of its own, or yours.** Users have a password, and two-factor if they like. If you run an identity provider (OIDC), such as Authentik, Keycloak or Authelia, they can sign in through that.
- **Discogs, both ways.** It imports a Discogs collection, and keeps the Copies and the Discogs collection in step.
- **Rips you can trust.** An Agent on a Linux machine with a drive rips CDs with Discurator's own ripping engine, which reads the drive directly. Every Rip is checked against AccurateRip and CTDB, and its Verdict tells you how far to trust it.
- **Files that match the shelf.** Agents scan the Media libraries on their machines and find the albums in them. They show which Copies have files and which don't, and tag, rename, copy and move those files.
- **Nothing lost.** Every change to the catalogue and the collection is in the history, and can be undone, deletions included.
- **Open to your tools.** The web app and your own scripts use the same REST API, documented with OpenAPI. AI agents can use its MCP server.

**What it doesn't do (yet).**
- **It isn't a music player or a streaming server.** Point one at the Media libraries it keeps.
- **It rips CDs only.** Vinyl and tapes go in the catalogue, but aren't digitised.
- **The Agent needs Linux,** to rip your CDs and to look after your music files. It comes as packages for Fedora, Enterprise Linux, Debian and Ubuntu.
- **Not everything is packaged yet:** the server's image is x86_64 only.

**Why it exists.** When the project started, no open-source application had the whole feature set it set out to have: managing a music library both physical and digital, ripping CDs and keeping track of the Rips, high-quality metadata, and noticing and fixing metadata drift, when a Media library's tags and the catalogue stop agreeing. Discurator does all of these, in one place.

## Install it

**The server** is one container image, `ghcr.io/discurator/discurator`, with the web app in it. It runs next to PostgreSQL with Docker Compose, behind your HTTPS reverse proxy. An identity provider is optional. [Installing the server](https://docs.discurator.org/server/install.html) takes you through it: download `deploy/compose.yaml` and `env.example`, fill in the settings and secrets, run `docker compose up -d`, and make the first User with the code in its log.

**An Agent** goes on each machine that rips CDs or holds a Media library. It's a package from Discurator's signed repositories. On Fedora, or Enterprise Linux 9 or 10:

```bash
sudo dnf install https://packages.discurator.org/rpm/discurator-release.rpm
sudo dnf install discurator-agent
```

On Debian 12 or 13, or Ubuntu 22.04, 24.04 or 26.04:

```bash
curl -fsSLO https://packages.discurator.org/apt/discurator-release.deb
sudo apt install ./discurator-release.deb
sudo apt update
sudo apt install discurator-agent
```

`discurator-release` adds the repository and its signing key, and upgrades keep them up to date. [Installing an Agent](https://docs.discurator.org/agent/install.html) covers registering it with the server and starting it.

**Building it yourself.** The Rust toolchain is pinned in `rust-toolchain.toml`, so rustup installs it on first use. The web app needs Node.

```bash
cargo build --release -p discurator-server -p discurator-agent
npm --prefix web ci && npm --prefix web run build
```

The server serves the built web app from `DISCURATOR_WEB_ROOT`. The Agent builds anywhere, but ripping CDs works only on Linux. "Working on it" below has the rest.

## Built on

- **The server** (`crates/server`): Rust, with axum and sqlx, on PostgreSQL 18. It keeps the catalogue, pulls from MusicBrainz and Discogs, and plans the work the Agents do. It serves the API under `/api`, its OpenAPI document at `/openapi.json` (checked in as `crates/server/openapi.json`), and the web app at `/`.
- **The web app** (`web/`): React and TypeScript, with an API client generated from that document.
- **The Agent** (`crates/agent`): Rust. It keeps a WebSocket open to the server and does what the server plans. Its ripping engine (`crates/drive`) sends the drive's MMC commands itself, over Linux's SG_IO, and comes with a simulated drive for the tests.
- **The protocol** (`crates/protocol`): the messages between the server and the Agents.

`GLOSSARY.md` has the project's language. Each release is also published on GitHub, in the `discurator` organisation, as one snapshot commit of its tree, with the image on ghcr.io and the Agent's packages in public repositories.

## Status and contributing

Discurator is under active development, and AI agents are used in its development. Bug reports and ideas are welcome as issues, and so are pull requests. A pull request isn't merged on GitHub, though: an accepted one is applied upstream with you credited, and comes back in the next release.

Issues and pull requests written with AI are accepted from capable current models, at medium reasoning effort or above, with high recommended. Lighter models and lower efforts aren't accepted at this point. `CONTRIBUTING.md` has the details.

## Working on it

The server and its tests need PostgreSQL 18 (`docs/agents/rewrite/dev-database.md`). Then:

```bash
DISCURATOR_DATABASE_URL=$DATABASE_URL DISCURATOR_DEV_SIGN_IN=true cargo run -p discurator-server
npm --prefix web ci && npm --prefix web run dev
```

The server listens on `127.0.0.1:8080`, and the web app's dev server on http://localhost:5173 proxies the API to it.

Comments in the code cite decisions ("ADR" and a number) and issues ("#" and a number). They lead into the project's private records, not to anything on GitHub. The documents say what was decided and why in their own words.

The checks CI runs:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web run build
npm --prefix web run test:smoke
python3 -m pytest scripts/tests   # the scripts' tests; pytest from scripts/tests/requirements.txt
```

The guides for each part, for people and agents alike (`AGENTS.md` is where an agent starts):

- `docs/agents/rewrite.md`: the server and the workspace: the dev database, queries and `.sqlx/`, migrations, the API's conventions, tests, CI and versions.
- `docs/agents/web.md` and `docs/agents/web-design.md`: the web app, regenerating its API client, and the smoke test.
- `docs/agents/agent.md`: the Agent, its configuration, the systemd unit and building the packages.
- `docs/agents/image.md`: the container image.
- `docs/guide/`: the docs site's pages (`mdbook serve docs` shows them).

## Licence

Discurator is MIT-licensed (`LICENSE`), Copyright (c) 2026 The Discurator contributors: all of it, the Agent included.

## Repository layout

| Path | What |
|------|------|
| `crates/server/` | the server, its migrations, tests and OpenAPI document |
| `crates/agent/` | the Agent |
| `crates/protocol/` | the messages between them |
| `crates/drive/` | the native ripping engine's drive: MMC commands over SG_IO |
| `.sqlx/` | sqlx's checked-in query data, for offline builds |
| `web/` | the web app |
| `Dockerfile` | the image (`ghcr.io/discurator/discurator`): the release server and the built web app |
| `packaging/` | the Agent's RPM and DEB, systemd unit and example config, and `version.sh` |
| `deploy/` | the compose file and settings for running it |
| `scripts/` | development scripts, with their tests in `scripts/tests/` |
| `.github/workflows/` | CI, on GitHub Actions |
| `docs/` | the docs site (`docs/guide/`) and the guides for working on the code (`docs/agents/`) |
| `CHANGELOG.md` | every release's notes |
