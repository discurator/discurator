# Signing in

Users sign in with a username and a password, through an identity provider (OIDC) of yours, or either. The settings in `.env` decide which:

| You set | Users sign in with |
|---|---|
| nothing | a password |
| `DISCURATOR_OIDC_*` | the provider |
| `DISCURATOR_OIDC_*` and `DISCURATOR_PASSWORD_SIGN_IN=true` | either |

It's the same User either way, with the same Collections, API tokens and history. So a server can start with passwords and get a provider later, or give one up.

## Passwords

Without an identity provider there's nothing to set up. The [Setup code](install.md#the-first-user) makes the first User, and an Administrator [adds the others](admins.md#adding-a-user).

- **A new User** gets a **Temporary password** from the Administrator who adds them. It works for 7 days, and only to choose a password of their own. The server sends no email, so the Administrator passes it on.
- **A password** has at least 12 characters. There are no other rules.
- **Someone who forgot theirs** asks an Administrator, who [resets it](admins.md#what-you-can-do-with-a-user). An Administrator who forgot their own can use [the command line](admins.md#the-command-line).
- **Wrong passwords:** after five for one username, it has to wait before the next try, a minute at most. [A setting](reverse-proxy.md#where-sign-ins-come-from) also counts them for each address.
- **Two-factor:** each User can turn on a six-digit code from an authenticator app, in [their own settings](../using/history-and-account.md#two-factor). It needs the server's secret key, which [installing](install.md#settings-and-secrets) makes. There are no recovery codes: an Administrator [resets two-factor](admins.md#what-you-can-do-with-a-user) for someone who lost their phone, or [the command line](admins.md#the-command-line) does.

Signing in lasts 30 days, whichever way it's done.

## An identity provider

Anyone in the group you name can sign in through the provider, and their User is made at their first sign-in. These steps set it up with Authentik; [other providers](#other-providers) follow.

### Authentik

In Authentik's admin interface:

1. **A group.** Directory → Groups → Create: `discurator-users`. Add whoever may sign in.
   Optionally, a second group, `discurator-admins`, for those who should be Administrators ([Who is an Administrator](admins.md#who-is-an-administrator)). They need to be in `discurator-users` too.
2. **A provider.** Applications → Providers → Create → OAuth2/OpenID Provider:
   - Name: `Discurator`. Authorization flow: either of the default ones.
   - Client type: Confidential.
   - Redirect URIs: `Strict`, `https://discurator.example.org/api/auth/callback` (your hostname).
   - Signing key: pick a certificate, such as `authentik Self-signed Certificate`. Discurator only accepts ID tokens signed with RS256, which needs one. Without one, Authentik signs with the client secret (HS256), and every sign-in fails.
   - Scopes: leave the defaults (`openid`, `email`, `profile`). Authentik's `profile` scope carries the `groups` claim.
3. **An application.** Applications → Applications → Create: name `Discurator`, slug `discurator`, provider `Discurator`. Optionally, bind the `discurator-users` group to it (Policy / Group / User Bindings), so Authentik itself turns everyone else away.

Then put the provider's Client Secret into `secrets/oidc_client_secret` (paste it, then Enter and Ctrl-D):

```bash
cat > secrets/oidc_client_secret
```

and the rest into `.env`:

```ini
DISCURATOR_OIDC_ISSUER=https://auth.example.org/application/o/discurator/
DISCURATOR_OIDC_CLIENT_ID=<the Client ID>
DISCURATOR_OIDC_REDIRECT_URL=https://discurator.example.org/api/auth/callback
DISCURATOR_OIDC_REQUIRED_GROUP=discurator-users
# Optional: its members are Administrators.
DISCURATOR_OIDC_ADMIN_GROUP=discurator-admins
```

The issuer is the application's slug URL, with the trailing slash. Authentik's provider page shows it as "OpenID Configuration Issuer". The redirect URL must be exactly what the provider has.

On a server that Users already sign in to with passwords, add `DISCURATOR_PASSWORD_SIGN_IN=true` as well, or their passwords stop working ([below](#passwords-beside-the-provider)).

Then `docker compose up -d` starts the server with the new settings, and the sign-in page offers the provider.

### Other providers

Any OIDC provider works the same way, as long as it does two things:
- it signs ID tokens with RS256;
- it puts a list of group names in a claim, in the ID token or from its userinfo endpoint.

Register a confidential client with the redirect URL above, and give `.env` its issuer, client ID and secret. `DISCURATOR_OIDC_GROUPS_CLAIM` names the claim when it isn't `groups`.

The server doesn't start with only some of these settings: its log names the ones that are missing. It contacts the provider only when someone signs in, so any other mistake shows up then. [Troubleshooting](../troubleshooting.md) lists what each failure looks like.

`DISCURATOR_OIDC_DISPLAY_NAME` is what the web app calls the provider: with `Authentik`, the button says "Sign in with Authentik". Without it, it says "Sign in with single sign-on".

**No forward auth.** Don't put the provider's forward auth (an Authentik outpost, oauth2-proxy and the like) in front of Discurator. It signs Users in itself, and forward auth would turn away the Agents, which have no browser session.

## Passwords beside the provider

With a provider set up, passwords are off unless `.env` says otherwise:

```ini
DISCURATOR_PASSWORD_SIGN_IN=true
```

The sign-in page then has the provider's button, and a username and password under it. This is for someone who isn't at the provider, and it's a way in when the provider is down.

**Someone who comes from the provider** has no password until an Administrator gives them one: **Settings › Users**, the User, **Set a password**. You can't do that for yourself there, but the command line can:

```bash
docker compose exec server discurator-server users reset-password you@example.org --username you
```

Both show a Temporary password, once. The User can still sign in through the provider, as the same User. Two-factor is only asked for after a password: the provider has its own.

### Connecting a User to the provider

Someone who has a password already connects the provider themselves, while they're signed in: **Settings › Security**, **Connect Authentik** (or whatever yours is called). They sign in there once, and can then use either.

**They should do that before they sign in through the provider.** Otherwise that first sign-in makes a second User, with nothing in it. Discurator never joins two Users because their email addresses are the same, since whoever can set an address at the provider could then take over someone else's User. If it has happened, delete the new, empty User in **Settings › Users**, and then connect.

### Leaving a group at the provider

The provider is asked only when someone signs in through it. So someone you take out of the required group there can't sign in that way any more, but **they keep**:
- their password, if they have one;
- the session they're in, for up to 30 days;
- their API tokens, until they're revoked.

**To stop someone at once, disable them:** **Settings › Users**, the User, **Disable**. They're signed out, can't sign in either way, and their tokens stop working. Everything they own stays.

### Turning the provider off

Do this in order, so that nobody is locked out:

1. **Turn passwords on** beside the provider, with `DISCURATOR_PASSWORD_SIGN_IN=true` and `docker compose up -d`.
2. **Give every User a password,** as above, yourself included, and have them all sign in with it.
3. **Keep an Administrator.** Those whom the provider's admin group made stop being Administrators without it. Make yourself one on the command line, which works also while the group makes you one:

   ```bash
   docker compose exec server discurator-server users promote you@example.org
   ```

4. **Take the provider out:** remove every `DISCURATOR_OIDC_*` line from `.env`, and empty its secret. The server doesn't start while the secret is there without the rest.

   ```bash
   : > secrets/oidc_client_secret
   docker compose up -d
   ```

Everyone keeps their Collections, tokens and history. Someone who has no password yet can get one from an Administrator afterwards too. A User group whose members came from a group at the provider loses them, so add them by hand.
