# Optional features

None of these is needed to run Discurator.

## Discogs accounts

Each Collection can be linked to a Discogs account. Out of the box, a User links one by pasting the account's personal access token (discogs.com → Settings → Developers → Generate token). With a Discogs app of your own, Users can instead connect their Discogs account once, in Settings › Discogs, and link their Collections to it without a token. Tokens keep working either way, and links made with them stay as they are.

1. **Register the app.** On discogs.com, signed in: Settings → Developers → Create an Application.
   - Give it a name that Users will recognise, since Discogs shows it when they connect.
   - As its callback URL, give this server's public URL followed by `/api/me/discogs/callback`: `https://discurator.example.org/api/me/discogs/callback`. Discogs sends Users back to the address they have Discurator open at, or, with an [identity provider](sign-in.md#an-identity-provider), to the scheme and host of `DISCURATOR_OIDC_REDIRECT_URL`. So give the one address that everyone uses.

   Discogs then shows the app's consumer key and consumer secret.
2. **The secret** goes in a file of its own, like the others:

   ```bash
   printf '%s\n' 'the-consumer-secret' > secrets/discogs_consumer_secret
   chmod 0644 secrets/discogs_consumer_secret
   ```

3. **Hand both to the server** in `compose.override.yaml` beside `compose.yaml`, which compose reads on its own. It isn't in `compose.yaml` because compose refuses to start without a secret file it names, and most deployments have none:

   ```yaml
   services:
     server:
       secrets:
         - discogs_consumer_secret
       environment:
         DISCURATOR_DISCOGS_CONSUMER_KEY: "the-consumer-key"
         DISCURATOR_DISCOGS_CONSUMER_SECRET_FILE: /run/secrets/discogs_consumer_secret
   secrets:
     discogs_consumer_secret:
       file: ./secrets/discogs_consumer_secret
   ```

4. **Restart** (`docker compose up -d`). The log says `Users can connect their Discogs accounts through this server's Discogs app`. It refuses to start with only one of the two settings.

Connecting, linking and what follows are in [Discogs](../using/discogs.md), for Users. A User's connection is kept sealed with the secret key, like the tokens. Disconnecting in Settings, or revoking the app on discogs.com (Settings → Applications), leaves the Collections linked through it to be linked again. A test instance needs an app of its own, since the callback names its host, or none.

## The MCP server

The server can answer AI agents and other MCP clients at `https://discurator.example.org/api/mcp`. It offers tools for searching, reading and changing what Discurator holds, acting as the User whose token they sign in with and held to the same rules as the web app.

It's off until an Administrator turns it on, in the web app (**Settings › MCP server**) or on the command line. It needs no change to the deployment, no setting and no restart. A reverse proxy that passes `/api/` on passes it on too.

```bash
docker compose exec server discurator-server settings show
docker compose exec server discurator-server settings mcp on    # or off
```

A client signs in with an API token that has the **MCP** Token scope, made in **Settings › API tokens**. Tick MCP, and Read-only for an agent that should only look. Users connect their own clients as [The history, and your account](../using/history-and-account.md#the-mcp-server-from-an-ai-client) says. An Administrator can make one on the command line too:

```bash
docker compose exec server discurator-server tokens create --user you@example.org --name "Claude Code" --mcp --no-api
```

Then, for Claude Code:

```bash
claude mcp add --transport http discurator https://discurator.example.org/api/mcp --header "Authorization: Bearer dsp_…"
```

Any client that can send a fixed header works the same way. Clients that can only sign in with OAuth can't connect yet, since the server doesn't offer it. Every call is logged at `info` with the User, the token and the tool. `settings mcp raw-api on` also offers `api_request`, which makes any REST call, to tokens with both the API and MCP Token scopes. It's for testing, and off by default.

## Apple Music artwork

A Release's Images › Import › Apple Music looks for album artwork in the Apple Music store of the Release's country, or of `DISCURATOR_APPLE_MUSIC_COUNTRY` (`us` by default) when that country has none ([Installing the server](install.md), Settings and secrets). Using it is in [The catalogue](../using/catalogue.md#images).
