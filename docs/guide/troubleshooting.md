# Troubleshooting

Start with the logs: `docker compose logs server` for the server, `journalctl -u discurator-agent` for an Agent. Both say what they couldn't do, in a line of its own. For more detail, set `RUST_LOG=debug` (the server's `environment`) or `log.level = "debug"` (the Agent's `config.toml`).

## The server

**It won't start.** A setting or secret file that's missing stops compose before the server starts, naming it. A configuration the server can't use stops it with an error in its log. Common ones:
- a setting given both directly and as `_FILE`;
- "OIDC sign-in is half configured": only some of the `DISCURATOR_OIDC_*` settings are there. Set the ones it names, or, without an identity provider, remove them all and empty `secrets/oidc_client_secret`;
- "nobody could sign in": `DISCURATOR_PASSWORD_SIGN_IN` is `false`, and there's no identity provider;
- a `DISCURATOR_DISCOGS_CONSUMER_KEY` without its secret.

**It's `(unhealthy)`.** The health check passes only while the server answers and reaches the database. `docker inspect --format '{{json .State.Health}}' <container>` has the last answers, and `docker compose ps` shows whether PostgreSQL is up.

**It won't start after a downgrade.** Migrations only go forward. Run the newer image again, or restore the dump taken before the upgrade ([Upgrading](upgrading.md)).

**"left alone the image files no database row names".** The server was started on a data volume whose database doesn't name its images: an empty or wrong database, or a restore done in the wrong order. [Backups and restoring](backups.md) says what to do.

## Signing in

**"The Setup code is wrong".** The server makes a new code each time it starts while it has no Users. Use the last one in `docker compose logs server` ([The first User](server/install.md#the-first-user)).

**The first page asks to sign in, not for a Setup code.** The server has a User already, or passwords are off because it has an identity provider. `docker compose exec server discurator-server users list` shows the Users, and `users add` [adds an Administrator](server/admins.md#the-command-line).

**"The username or the password is wrong".** The server says the same whatever is wrong: the username, the password, a Temporary password older than 7 days, or a disabled User. Its log says which. An Administrator can [reset the password](server/admins.md#what-you-can-do-with-a-user), and the command line does it for the last Administrator.

**Passwords stopped working after adding an identity provider.** A provider turns them off unless `DISCURATOR_PASSWORD_SIGN_IN=true` is set too ([Passwords beside the provider](server/sign-in.md#passwords-beside-the-provider)).

**Two-factor codes are always wrong.** The codes depend on the time, so check the clock of the phone and of the server. If the server's log says that the secret doesn't open with its secret key, `secrets/secret_key` was changed: put the old one back, or [reset two-factor](server/admins.md#what-you-can-do-with-a-user).

**A User has no Collections after signing in through the provider.** They had a User with a password, and now have a second one: [connect it](server/sign-in.md#connecting-a-user-to-the-provider).

**"Signing in needs HTTPS".** The page came over plain HTTP, where browsers drop the session's `Secure` cookie. Serve it over HTTPS and open its `https://` address ([The reverse proxy](server/reverse-proxy.md)). On a home network without HTTPS, [a setting allows plain HTTP](server/reverse-proxy.md#plain-http-on-a-home-network).

**Signing in over plain HTTP brings back the sign-in page,** with `DISCURATOR_ALLOW_PLAIN_HTTP` on. The browser still has a cookie from the same host's `https://` address, which plain HTTP can't replace. Sign out there, or clear the site's cookies.

**"This sign-in wasn't started in this browser".** The sign-in cookie didn't come back. Almost always the site is served over plain HTTP, where browsers drop `Secure` cookies; the message says so when the proxy's `X-Forwarded-Proto` shows it. Serve it over HTTPS ([The reverse proxy](server/reverse-proxy.md)). It also happens when the sign-in was started on another hostname than `DISCURATOR_OIDC_REDIRECT_URL`'s.

**Every sign-in through the identity provider fails.** Check four things:
- the provider signs ID tokens with RS256 (in Authentik, the provider needs a signing key);
- the issuer has its trailing slash;
- the redirect URL is exactly the provider's;
- the client secret in `secrets/oidc_client_secret` is the provider's.

The server's log names which it was.

**"You aren't in the group that may use Discurator".** The User isn't in `DISCURATOR_OIDC_REQUIRED_GROUP`, or the provider doesn't send groups in the claim the server reads (`groups`, or `DISCURATOR_OIDC_GROUPS_CLAIM`).

**Not an Administrator after being added to the group.** The provider's group is read at sign-in: sign out and in again ([Who is an Administrator](server/admins.md#who-is-an-administrator)).

## Agents

**It doesn't start.** A configuration it can't use stops it with a one-line error in `systemctl status discurator-agent`, and it isn't restarted until that's fixed. Typical ones:
- an empty token file;
- a key `config.toml` doesn't know;
- no `server`.

**It isn't connecting.** Check what the journal says:
- **"the server doesn't accept this token":** the token is wrong or was replaced. Make a new one with **New token**, in the **More** menu on the Agent's row ([Installing an Agent](agent/install.md)).
- **"the server refused the Agent: it is disabled":** enable it in Settings › Agents and Drives.
- **"protocol version mismatch":** the Agent and the server are on releases too far apart. Upgrade the older one ([Upgrading](upgrading.md)).
- **"the server answered" with another status, again and again:** the reverse proxy may not pass WebSocket upgrades on `/api/agent/ws` ([The reverse proxy](server/reverse-proxy.md)).

**It can't write to a Media library.** The Agent warns at startup about each root it can't write to, and says what to change. Usually one of these is missing:
- a `ReadWritePaths=` line in its drop-in;
- the library's group;
- with NFS, an ACL.

[Configuring an Agent](agent/configure.md) has a command that checks it.

**A Drive has no read offset.** The server has no drive offset list yet, or the Drive isn't in it ([Drives and ripping](agent/drives.md)).

**Scans are slow on one disk.** Set `scan_threads = 1` ([Configuring an Agent](agent/configure.md)).

## Reporting a problem

Open an issue at <https://github.com/discurator/discurator/issues> with:
- the versions: `/healthz` for the server, `discurator-agent --version` for an Agent;
- what you did and what happened;
- the log lines around it.

Leave out tokens, and anything else you'd rather not publish.
