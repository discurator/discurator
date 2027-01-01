# Upgrading

Each release's notes (`CHANGELOG.md`, and the release on GitHub) start with what to do before upgrading: a setting to change, a migration that takes a while. Read them first, for every release between yours and the new one.

```bash
# Set DISCURATOR_TAG in .env to the new <version> first.
docker compose exec -T postgres pg_dump -U discurator -Fc discurator > before-upgrade.dump
docker compose pull
docker compose up -d
```

Take the new release's `compose.yaml` and `env.example` too, when its notes say they changed.

**Migrations only go forward.** The new server applies its database migrations as it starts. An older image won't run against a database a newer one has migrated, so going back means restoring the dump taken before the upgrade ([Backups and restoring](backups.md)).

**Upgrade the Agents** around the same time, with `sudo dnf upgrade` on Fedora and Enterprise Linux, or `sudo apt update && sudo apt upgrade` on Debian and Ubuntu ([Installing an Agent](agent/install.md#upgrading-and-removing-it)). The server accepts only Agents that speak its version of their protocol. When an upgrade raises it, the Agents on the other side of it are refused until they are upgraded too, and `systemctl status discurator-agent` says so.

**Versions.** Releases follow Semantic Versioning:
- a patch release fixes things;
- a minor release adds things;
- a major release can change what you must do, and its notes say what.

The REST API keeps the same promises ([The REST API](api/index.md)).

**A new major PostgreSQL version:** dump the database, start the new version on a fresh volume, and restore the dump into it ([Backups and restoring](backups.md)).

**Secrets still in `.env`.** An instance set up while the secrets were still in `.env` (`POSTGRES_PASSWORD`, `DISCURATOR_SECRET_KEY`, `DISCURATOR_OIDC_CLIENT_SECRET`) needs them moved into `secrets/` first, with the same values ([Installing the server](server/install.md), Settings and secrets). Then take them out of `.env`.
