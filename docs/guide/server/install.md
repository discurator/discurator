# Installing the server

The server and the web app are one container, with PostgreSQL beside it. The repository's `deploy/` directory holds the files:
- `compose.yaml`: the server and PostgreSQL, with their volumes;
- `env.example`: the settings, to copy to `.env`.

This page goes from nothing to a server you're signed in to as its first Administrator:
1. [Get the files](#get-the-files), and pick [an image](#which-image).
2. Fill in [the settings and secrets](#settings-and-secrets).
3. Choose [how browsers reach it](#how-browsers-reach-it).
4. [Start it](#start-it), and make [the first User](#the-first-user) with the Setup code from its log.

Users sign in with a username and a password. If you have an identity provider, such as Authentik, Keycloak or Authelia, they can sign in through that instead, or either way: see [Signing in](sign-in.md). You can add one later.

## Get the files

Copy `deploy/compose.yaml` and `deploy/env.example` from the release you're installing into a directory of their own on the host, for example `/srv/discurator`. The compose project is called `discurator`, which names its containers and volumes. If another compose project on the host is already called `discurator`, set `COMPOSE_PROJECT_NAME` in `.env` to something else.

## Which image

The image is `ghcr.io/discurator/discurator`, and it's public, so pulling it needs no sign-in. Its tags are:

- `<version>`, such as `1.10.0`: a release. It never changes.
- `latest`: the newest release. It moves.

`DISCURATOR_TAG` in `.env` picks one, and compose refuses to start without it. Pin a release, and move it forward on purpose ([Upgrading](../upgrading.md)).

About the image:
- **What's in it:** the server and the web app it serves. PostgreSQL runs beside it, as `compose.yaml` has it.
- **Platform:** `linux/amd64`.
- **How it runs:** as UID 10001, listening on port 8080, with its files on a volume at `/data`.
- **Labels:** the OCI labels say its version, licence (MIT) and source: `docker inspect --format '{{json .Config.Labels}}' ghcr.io/discurator/discurator:<version>`.
- **Where it comes from:** each release's image is the one its tests passed on, so a version's digest never changes.

## Settings and secrets

The settings go in `.env`, and the secrets in files of their own in `secrets/`, beside `compose.yaml`:

```bash
cp env.example .env
install -d -m 0700 secrets
openssl rand -hex 32 > secrets/postgres_password
openssl rand -base64 32 > secrets/secret_key
touch secrets/oidc_client_secret   # stays empty without an identity provider
chmod 0644 secrets/*
```

compose hands each file to the containers as a [secret](https://docs.docker.com/compose/how-tos/use-secrets/), mounted at `/run/secrets/<name>`, so the secrets don't show in the containers' environment or in `docker inspect`. Each file holds only the value; a trailing newline is left off. compose needs all three files to be there, also the one that's empty. It mounts them as they are, so they must be readable by the containers' users (the server's UID 10001 and PostgreSQL's 999), hence 0644 inside a directory only you can open.

With Podman on a system with SELinux, such as Fedora, the containers may not read them until the files have the containers' label. Without it, the logs say `Permission denied` for `/run/secrets/…`:

```bash
chcon -t container_file_t secrets/*
```

| Secret file | What it holds |
|---|---|
| `secrets/postgres_password` | The database's password, which PostgreSQL (`POSTGRES_PASSWORD_FILE`) and the server (`DISCURATOR_DATABASE_PASSWORD_FILE`) both read. PostgreSQL reads it only when its volume is created, so changing it later means `ALTER USER discurator PASSWORD …` as well. |
| `secrets/secret_key` | The server's secret key, which seals the Discogs tokens that Collections are linked with, Users' Discogs connections, and the secrets of two-factor. Losing it means linking every Collection again and resetting two-factor for everyone who has it on, and changing it isn't supported yet. |
| `secrets/oidc_client_secret` | The identity provider's client secret, or nothing when you have none: see [Signing in](sign-in.md#an-identity-provider). |

In `.env`, set the first three of these, and leave the rest until you need them:

| Setting in `.env` | What to put there |
|---|---|
| `DISCURATOR_TAG` | The image's tag: a release, such as `1.10.0`. |
| `DISCURATOR_MUSICBRAINZ_CONTACT`, `DISCURATOR_DISCOGS_CONTACT` | A URL or an email address MusicBrainz and Discogs can reach you at. It goes in the User-Agent, as both ask. |
| `DISCURATOR_BIND` | Optional, `127.0.0.1:8080` by default: where the host publishes the server's port, for the reverse proxy. |
| `DISCURATOR_ALLOW_PLAIN_HTTP` | Optional, `false` by default: `true` lets Users sign in over plain HTTP. Only for a trusted home network without HTTPS, since anyone on the network can then read passwords and sessions: see [The reverse proxy](reverse-proxy.md#plain-http-on-a-home-network). |
| `DISCURATOR_TRUSTED_PROXIES` | Optional: your reverse proxy's address, so that wrong passwords are slowed down for each address they come from, not only for each username. See [The reverse proxy](reverse-proxy.md#where-sign-ins-come-from). |
| `DISCURATOR_PASSWORD_SIGN_IN` | Optional: whether Users can sign in with a password. Unset, they can when there is no identity provider, and can't when there is one. `true` allows both ways: see [Signing in](sign-in.md#passwords-beside-the-provider). |
| `DISCURATOR_OIDC_*` | Optional: your identity provider, from its own settings. See [Signing in](sign-in.md#an-identity-provider). |
| `DISCURATOR_DISCOGS_PUSH` | Optional, `true` by default: Copies are pushed to their Collections' Discogs accounts. `false` makes Discogs read-only for this server: imports and Discogs pulls still read it, but nothing is written to it. Set it on a test instance running on a copy of another's database ([Backups and restoring](../backups.md)). |
| `DISCURATOR_APPLE_MUSIC_COUNTRY` | Optional, `us` by default: the Apple Music store (a country's two-letter code) where a Release's Images › Import › Apple Music looks for album artwork when the Release's country has no store of its own. The server asks Apple's iTunes Search API only when a User opens that dialog or imports, at most one request every three seconds. Apple's terms are for promoting its store, so keep the artwork to your own Media libraries. |
| `DISCURATOR_TRANSFER_SPOOL_MIB` | Optional, `2048` by default: how many MiB the Transfer spool on the `data` volume may hold at once, for files copied or moved between Agents ([Media libraries](../agent/libraries.md)). A bigger file still goes through, on its own. Leave this much free on the volume. |
| `DISCURATOR_DRIVE_OFFSETS` | Optional: your own drive offset list, as a path in the container ([Drives and ripping](../agent/drives.md)). |

`compose.yaml` passes these to the containers, and compose refuses to start while one of the first three or a secret file is missing. Every other setting is in the server's source, `crates/server/src/config.rs`, as `DISCURATOR_<FIELD>`; to set one, add it to the server's `environment` in `compose.yaml`. Any of the server's secrets can instead be set directly (`DISCURATOR_OIDC_CLIENT_SECRET`, `DISCURATOR_SECRET_KEY`, or the password in `DISCURATOR_DATABASE_URL`), but not both ways at once: the server refuses to start when a setting and its `_FILE` are both set.

## How browsers reach it

The server publishes its port only to its own host, and signing in needs HTTPS. So before the first sign-in, do one of these:

- **Put a reverse proxy in front of it,** on a hostname of its own with a certificate. [The reverse proxy](reverse-proxy.md) has the configuration for nginx, and one more setting, for where sign-ins come from. This is the way to run it, and the only one for a server that the internet can reach.
- **Allow plain HTTP,** on a home network you trust and without HTTPS: [two settings](reverse-proxy.md#plain-http-on-a-home-network), and what they cost.
- **Only try it,** in a browser on the same machine: `http://localhost:8080` works as it is.

## Start it

```bash
docker compose pull
docker compose up -d --wait
docker compose logs -f server
```

On every start the server applies any database migrations the image has, then listens on the host's `127.0.0.1:8080` (`DISCURATOR_BIND`). `--wait` waits until it's healthy. The image's health check, `discurator-server healthcheck`, asks the server's `/healthz` every 15 seconds, and passes only while the server answers and can reach the database:
- `docker compose ps` shows it as `(healthy)`, or `(unhealthy)` after three checks in a row have failed, such as while PostgreSQL is down.
- `docker inspect --format '{{json .State.Health}}' <container>` has the last answers.
- The check doesn't restart anything by itself.

The server can be asked by hand too:

```bash
curl -fsS http://127.0.0.1:8080/healthz
docker compose exec server discurator-server healthcheck
```

Both print `{"status":"ok","version":"…","database":"ok"}`.

The server logs a warning at startup for each optional thing it lacks, such as the secret key. A configuration it can't use stops it with an error in `docker compose logs server`.

## The first User

A new server has no Users, and the first one is an Administrator. So that nobody else can be first, making them takes a **Setup code**, which only whoever runs the server can read: it's in the log.

1. **Find the code:**

   ```bash
   docker compose logs server | grep "Setup code"
   ```

   The line ends with it: `… with this Setup code: xxxx-xxxx-xxxx-xxxx`. The server makes a new one each time it starts while it has no Users, so use the last one.
2. **Open your server's address** in a browser. It shows **Set up Discurator**.
3. **Fill in** the Setup code, a **Username** and a **Name** for yourself, and a password of at least 12 characters, twice.
4. **Press Set up Discurator.** You're signed in, as an Administrator. The code no longer works.

![Set up Discurator, a new server's first page: fields for the Setup code, with where to find it, and for the first User's Username, Name and Password](../images/first-start.png)

With an identity provider and no passwords there is no Setup code: the first sign-in through the provider makes the first User, and [Administrators](admins.md#who-is-an-administrator) says how they become one.

**What's next:**
- [Add the other Users](admins.md#adding-a-user).
- Turn on [two-factor](../using/history-and-account.md#two-factor) for yourself, if the internet can reach the server.
- [Install an Agent](../agent/install.md) on a machine that rips CDs or holds your music.
- Set up [backups](../backups.md).
