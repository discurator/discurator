# The reverse proxy

The server listens on `127.0.0.1:8080` (`DISCURATOR_BIND`) over plain HTTP. Serve it over HTTPS on a hostname of its own, at `/`: it can't live under a path prefix.

Signing in needs HTTPS. The session's cookie is `Secure`, so a browser drops it over plain HTTP (anywhere but `localhost`), and the sign-in page says so instead of offering a sign-in. The server also warns at startup when `DISCURATOR_OIDC_REDIRECT_URL` is `http://` on anything but a loopback address. Only on a home network you trust can you [do without it](#plain-http-on-a-home-network).

Four things matter besides `proxy_pass`:
- Agents keep a WebSocket open (`/api/agent/ws`);
- the web app keeps an event stream open (`/api/events`);
- image uploads can be up to 32 MiB;
- [a Mirror with a highest speed](../agent/libraries.md) keeps to it only if the proxy passes on what Agents send as it comes.

For nginx:

```nginx
# In the http block, once:
map $http_upgrade $connection_upgrade {
    default upgrade;
    ''      close;
}

server {
    listen 443 ssl;
    http2 on;
    server_name discurator.example.org;
    ssl_certificate     /etc/letsencrypt/live/discurator.example.org/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/discurator.example.org/privkey.pem;

    client_max_body_size 40m;

    location / {
        proxy_pass http://127.0.0.1:8080;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
        # The Agent WebSocket.
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection $connection_upgrade;
        # The event stream: send each event on at once.
        proxy_buffering off;
        # What Agents send: take it no faster than the server does, which
        # keeps to a Mirror's highest speed.
        proxy_request_buffering off;
    }
}
```

Another proxy needs the same: WebSocket upgrades passed through, no buffering of responses or requests, a body limit above 32 MiB, and `X-Forwarded-Proto`. `X-Forwarded-For` too, for what follows.

## Where sign-ins come from

Someone who guesses at passwords has to wait longer after each wrong one. The server counts them for each username, and can count them for each address as well, so that nobody can try one password on many usernames. Behind a proxy every request comes from the proxy, so the server has to know which one to ask: `DISCURATOR_TRUSTED_PROXIES` in `.env` names it. This matters where [Users sign in with a password](sign-in.md#passwords).

**A proxy on the same host** reaches the container through Docker's gateway, whose address this prints once the server has been started:

```bash
docker network inspect discurator_default --format '{{range .IPAM.Config}}{{.Gateway}}{{end}}'
```

```ini
DISCURATOR_TRUSTED_PROXIES=172.18.0.1
```

**A proxy in a container** on the same network gets another address each time it's made, so name the network instead. The same command with `.Subnet` in place of `.Gateway` prints it:

```ini
DISCURATOR_TRUSTED_PROXIES=172.18.0.0/16
```

If the proxy is on a network of its own that you connected the server to, name that one. Several addresses and networks go in one line, with commas between them: with two proxies one behind the other, name both.

**Check it** from another device than the server, once `docker compose up -d` has started it again. Send a wrong password with an address that is made up, to your own hostname:

```bash
curl https://discurator.example.org/api/auth/password -H 'Content-Type: application/json' \
  -H 'X-Forwarded-For: 198.51.100.1' -d '{"username": "nobody", "password": "wrong"}'
```

Then look at the server's log:

```bash
docker compose logs server | grep address=
```

`address=` should be that device's own address, as your proxy sees it. If it's `198.51.100.1`, anyone can make one up, because every request seems to come from an address in your list. Rootless Docker, Podman and Docker Desktop do that to a proxy in a container: it sees everyone at an address of its own network. Leave the setting out then, or run the proxy on the host.

If it's the proxy's address:
- the proxy doesn't send `X-Forwarded-For` (in nginx, `$proxy_add_x_forwarded_for` as above), or
- the setting names another address. The server then warns in its log which address sent the header. `docker compose down` removes the network, and the next one may have other addresses, so look again after it.

**Name only the proxy.** Whoever connects from an address in the list can say they come from anywhere, so don't list your home network, or anything else that browsers connect from. Without the setting, the server counts only by username, and says so when it starts.

An address may be wrong 20 times before it has to wait, and then for 5 seconds at first and at most a minute. IPv6 addresses count together by their first 64 bits, since one home has them all.

## Plain HTTP on a home network

If you have no HTTPS at home, a setting in `.env` lets Users sign in over plain HTTP, at an address such as `http://nas:8080`:

```ini
DISCURATOR_ALLOW_PLAIN_HTTP=true
# Publish the port to the network, not only to this host.
DISCURATOR_BIND=0.0.0.0:8080
```

**What it costs:** nothing between the browser and the server is encrypted. Anyone on the network, or on any device or Wi-Fi in between, can read:
- a password typed into Discurator, as it's sent;
- the session's cookie, and with it use Discurator as that User until they sign out;
- API tokens and Agents' tokens sent to an `http://` address.

So turn it on only on a home network where you trust everyone and everything, and never on a server that the internet can reach. For the same reason, choose a password that you use nowhere else. The server warns in its log at every start while the setting is on.

**What else changes:**
- Copy buttons don't work, since browsers keep the clipboard to HTTPS. Select the text and copy it yourself, a new token included.
- The camera can't scan barcodes. Type them instead.
- Without a proxy in front, leave `DISCURATOR_TRUSTED_PROXIES` out. Wrong passwords are then counted for each username.
- If Users sign in through an identity provider, its redirect URL and `DISCURATOR_OIDC_REDIRECT_URL` must have the same `http://` address. Some providers refuse one.

A request that comes over HTTPS still gets a `Secure` cookie with the setting on, as long as the proxy sends `X-Forwarded-Proto`. Use one address or the other, though: while a browser is signed in at `https://nas`, it refuses a sign-in at `http://nas:8080`, because it won't let plain HTTP replace a `Secure` cookie. Sign out at the HTTPS address first.
