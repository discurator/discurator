# Backups and restoring

Three things can't be made again:

| What | Where | How |
|---|---|---|
| The database, with the edit history | the `postgres` volume | `docker compose exec -T postgres pg_dump -U discurator -Fc discurator > discurator.dump` |
| Release images and Photos of Copies | `images/` on the `data` volume | `docker compose cp server:/data ./data-backup`, which copies the whole volume into a new directory `data-backup` (or back up the volume itself) |
| `.env` and `secrets/` | beside `compose.yaml` | Copy them somewhere safe, apart from the dumps. `secrets/secret_key` is the secret key, without which the database's Discogs tokens can't be opened, and Users with two-factor on can't sign in with their password. |

Dump the database before copying the images. The database says which Release or Copy each image file belongs to: a row with no file stays broken, while a file with no row is only set aside (below). `images/` appears on the volume with the first image.

The rest can be made again or isn't the server's:
- `drive-offsets.tsv` can be fetched again;
- `transfers/` holds only files on their way between Agents;
- the Agents' machines keep only their configuration and token;
- their Media libraries are your music, which you back up as you already do, or with a Mirror (below).

## The music: an offsite Mirror

A [Mirror](agent/libraries.md#mirrors-a-second-copy-on-another-disk-or-offsite) on an Agent on another machine is an offsite copy of a Media library that Discurator keeps up to date by itself. When the library is lost, [the Mirror takes over](agent/libraries.md#when-the-media-library-is-lost). What it isn't:
- **A backup of the database.** It holds music files, and nothing of what the server knows. The dump above is still needed, and is best kept offsite as well.
- **Offsite when it's on the same machine.** There it only protects against a failed disk.
- **Safe from the server.** Whoever controls the server can have the Mirror's files deleted, those in its trash too.
- **A history.** What you remove or replace stays in its trash for 30 days, or as long as you set, and is gone after that.

Until then, [restore it from the Mirror](agent/libraries.md#restoring-from-a-mirror).

## Restoring

To restore on a new host, follow these steps in this order:
1. Set up `.env` and `secrets/` as they were.
2. Start only PostgreSQL, and restore the dump.
3. Put the files back.
4. Only then start the server.

**Don't start the server on the restored files before the database is restored**, for the reason below.

```bash
docker compose up -d --wait postgres
docker compose exec -T postgres pg_restore -U discurator -d discurator --clean --if-exists < discurator.dump
docker compose run --rm --no-deps -v "$PWD/data-backup:/restore:ro" --entrypoint cp server -R /restore/. /data/
docker compose up -d
```

`pg_restore` must print nothing. After an error it carries on without what failed, so don't start the server on that database.


The files go back through the server's image, so they belong to its user (UID 10001), which must be able to write them. `docker compose cp` into the container would make them root's.

At every start the server looks for image files that no database row names, which an interrupted upload or import can leave:

- **When there are more than 10**, which is more than interruptions leave, it moves none of them and logs a warning (`left alone the image files no database row names`). This is what a server started against an empty or wrong database does: stop it, check `DISCURATOR_DATABASE_URL` or finish the restore, and start it again. If the database is the right one (say, a dump older than the files), the files it has no rows for stay on disk unused, and the warning comes at every start.
- **Otherwise** it moves them to `images/quarantine/<time>/` on the `data` volume and logs `moved image files no row names`. A later start puts back any that the database names by then, so after a restore done in the wrong order, finishing it and restarting brings them back. Files still in quarantine after 30 days are deleted.


## A test instance from a copy of production

A test instance can be refreshed from a copy of production's database, to try things on real data. This needs an identity provider on both: `adopt-copy` below moves the Users from one's application to the other's, and refuses without one. The test instance is a second deployment, with its own:
- `.env`, `secrets/` and volumes;
- OIDC application at the provider (so its own `DISCURATOR_OIDC_ISSUER`);
- secret key. Production's Discogs tokens don't open under it, and neither do the secrets of two-factor: someone who has it on signs in with their password here only after `discurator-server users reset-two-factor kim`.

A raw copy isn't safe to run as it is:
- production's sessions, API tokens and Agent tokens would work against it;
- its Jobs belong to production's Agents;
- its Users would sign in through the provider as new, empty Users, since a User is known there by their issuer and subject.

`discurator-server adopt-copy` fixes that, once, after the restore and before the server starts.

1. **Set the test instance's `.env`** with `DISCURATOR_DISCOGS_PUSH=false`, so that a Collection linked to Discogs there never pushes its test edits to the real collection.
2. **Dump production** (above), and **copy its Release images**.
3. **Restore it into the test instance**, with the test instance's server stopped:

   ```bash
   docker compose stop server
   docker compose exec -T postgres pg_restore -U discurator -d discurator --clean --if-exists --no-owner < production.dump
   docker compose run --rm --no-deps -v "$PWD/production-data:/restore:ro" --entrypoint cp server -R /restore/. /data/
   ```

4. **Adopt it**, giving production's `DISCURATOR_OIDC_ISSUER` exactly as production's `.env` has it:

   ```bash
   docker compose run --rm --no-deps server adopt-copy --from-issuer https://auth.example.org/application/o/discurator/
   ```

   It applies any newer migrations first, then:
   - moves the Users who signed in through that issuer to this instance's, keeping their subject;
   - ends every session and revokes every API token;
   - disables every Agent and replaces its token;
   - drops the Discogs tokens and Users' Discogs connections, keeping each link's account, folders and Import filter, and fails the Discogs pushes production was waiting to make;
   - ends the running Jobs, stops those that hadn't started, and ends the Rip sessions.

   It prints how many of each it changed. It refuses, and changes nothing, on a database that looks like this instance's own:
   - when no User signed in through `--from-issuer` (it lists the issuers there are);
   - when one already signs in through this instance's issuer;
   - when the two issuers are the same.

   So it refuses to run twice, or against production with production's own `.env`.
5. **Start the server** (`docker compose up -d`) and sign in. Everyone has their own Collections.
   - To rip or file music here, register this instance's own Agents, or make a new token for a copied one and enable it.
   - To use Discogs, link a Collection again (its **Discogs** tab, **Link again**).

Authentik gives its user the same subject in every application as long as both providers keep the default subject mode (`Based on the User's hashed ID`). That mode hashes the user's id with the installation's, not the application's. With another mode in either provider, the Users won't match. The command still moves them, but each one's first sign-in on the test instance lands on a new, empty User with no Collections, and `users list` then shows two Users for them. Set both providers to the same mode and restore again.
