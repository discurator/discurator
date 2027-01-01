# Signing in locally

Without any sign-in settings, a server has password sign-in (below). For local work, debug builds also have a fake sign-in, `DISCURATOR_DEV_SIGN_IN=true`. Release builds don't compile it in and refuse to start with it set:

```bash
curl -c jar -b jar -X POST -H 'content-type: application/json' \
  -d '{"subject": "kim", "name": "Kim", "is_admin": true}' 127.0.0.1:8080/api/auth/dev-login
curl -b jar 127.0.0.1:8080/api/me
```

All the fields are optional; an empty body signs in as `dev`. `"is_admin": true` (or `false`) makes the User an Administrator (or not) as they sign in; left out, they stay as they were. The web app's dev sign-in has an "As an Administrator" box, ticked by default, and the smoke test signs in as an Administrator unless a test says otherwise. It is registered with plain `.route()`, left out of the OpenAPI document, because that document must be the same in every build.

To set a new server up as its first User does, start it on an empty database without OIDC settings, and use the Setup code its log ends with:

```bash
curl -c jar -b jar -X POST -H 'content-type: application/json' \
  -d '{"setup_code": "<from the log>", "username": "kim", "name": "Kim", "password": "a password of my own"}' \
  127.0.0.1:8080/api/auth/setup
```

To sign in with a password on a server that has Users, add one on the command line. It prints a Temporary password, which only works to choose one's own:

```bash
DISCURATOR_DATABASE_URL=$DATABASE_URL cargo run -p discurator-server -- users add kim --admin
curl -c jar -b jar -X POST -H 'content-type: application/json' \
  -d '{"username": "kim", "password": "<the Temporary password>", "new_password": "a password of my own"}' \
  127.0.0.1:8080/api/auth/password
```

The cookie is `Secure`, which curl sends back over plain HTTP only to `127.0.0.1` and `localhost`.

To try an API token, make one with the session, call the API with it, and make the User an Administrator from the command line:

```bash
curl -b jar -X POST -H 'content-type: application/json' -d '{"name": "dev-script"}' 127.0.0.1:8080/api/me/tokens
curl -H 'Authorization: Bearer dsp_…' 127.0.0.1:8080/api/me
DISCURATOR_DATABASE_URL=$DATABASE_URL cargo run -p discurator-server -- users promote <id>
curl -b jar -X DELETE 127.0.0.1:8080/api/me/tokens/<id>
```

To try the event stream, keep one open and publish a test event (a `ping`) from another shell, with the same dev-only route rules:

```bash
curl -N -b jar 127.0.0.1:8080/api/events
curl -b jar -X POST -H 'content-type: application/json' \
  -d '{"message": "hello"}' 127.0.0.1:8080/api/events/dev-ping
curl -N -b jar -H 'Last-Event-ID: <an id from the stream>' 127.0.0.1:8080/api/events
```

To try the Agent WebSocket, register an Agent, run the agent with its token, and send it a command (debug builds only, with the same dev-only route rules). An empty body sends `job_available`, which makes it ask for a job:

```bash
curl -b jar -X POST -H 'content-type: application/json' -d '{"name": "dev-agent"}' 127.0.0.1:8080/api/agents
DISCURATOR_AGENT_SERVER=http://127.0.0.1:8080 DISCURATOR_AGENT_TOKEN=dsa_… cargo run -p discurator-agent
curl -b jar -X POST -H 'content-type: application/json' -d '{"type": "eject", "drive": {"device": "/dev/sr0"}}' 127.0.0.1:8080/api/agents/<id>/dev-command
```

To try a job, register an Agent that can host Media libraries, run the agent with a folder it allows, make a library there, then plan a job, read the dry run, execute it and read the results back (with the event stream open to watch `job_changed`):

```bash
mkdir -p /tmp/music
curl -b jar -X POST -H 'content-type: application/json' -d '{"name": "dev-library", "can_host_media_libraries": true}' 127.0.0.1:8080/api/agents
DISCURATOR_AGENT_ALLOWED_LIBRARY_ROOTS=/tmp/music DISCURATOR_AGENT_SERVER=http://127.0.0.1:8080 DISCURATOR_AGENT_TOKEN=dsa_… cargo run -p discurator-agent
curl -b jar -X POST -H 'content-type: application/json' -d '{"name": "Dev", "agent_id": <id>, "root_path": "/tmp/music"}' 127.0.0.1:8080/api/media-libraries
curl -b jar -X POST -H 'content-type: application/json' \
  -d '{"media_library_id": <id>, "steps": [{"op": "write_sidecar", "path": "A/hello.txt", "content": {"base64": "aGVsbG8K"}}]}' \
  127.0.0.1:8080/api/jobs
curl -b jar -X POST 127.0.0.1:8080/api/jobs/<id>/execute
curl -b jar 127.0.0.1:8080/api/jobs/<id>
```

To try plain HTTP off a loopback address, listen on every address and open the machine's own, `http://<its LAN address>:8080`, with the web app built. Without the setting the sign-in page says that it needs HTTPS:

```bash
DISCURATOR_LISTEN=0.0.0.0:8080 DISCURATOR_ALLOW_PLAIN_HTTP=true DISCURATOR_WEB_ROOT=web/dist \
  DISCURATOR_DATABASE_URL=$DATABASE_URL DISCURATOR_DEV_SIGN_IN=true cargo run -p discurator-server
```

Only do it on a network you trust: with the dev sign-in on, anyone who reaches the port can sign in.

To go through real OIDC instead, run the fake provider from the tests. It prints the `DISCURATOR_OIDC_*` settings to start the server with, then signs everyone in as `alice`:

```bash
FAKE_OIDC_PORT=8081 cargo test -p discurator-server --test integration auth::serve_a_fake_provider -- --ignored --exact --nocapture
curl -L -c jar -b jar '127.0.0.1:8080/api/auth/login?return_to=/api/me'
```

To try the Mac app's device sign-in (`docs/agents/rewrite/device-sign-in.md`) without the app, play its part: make a verifier and its challenge, allow with a session, and exchange the code:

```bash
verifier=$(openssl rand -base64 48 | tr '+/' '-_' | tr -d '=\n')
challenge=$(printf %s "$verifier" | openssl dgst -sha256 -binary | openssl base64 | tr '+/' '-_' | tr -d '=\n')
open "http://127.0.0.1:8080/api/auth/device/start?code_challenge=$challenge&redirect_uri=discurator://signed-in&device=Dev%20Mac"
curl -b jar -X POST -H 'content-type: application/json' \
  -d "{\"code_challenge\": \"$challenge\", \"redirect_uri\": \"discurator://signed-in\", \"device\": \"Dev Mac\"}" \
  127.0.0.1:8080/api/auth/device/allow
curl -X POST -H 'content-type: application/json' \
  -d "{\"code\": \"dsc_…\", \"code_verifier\": \"$verifier\"}" 127.0.0.1:8080/api/auth/device/token
curl -H 'Authorization: Bearer dsd_…' 127.0.0.1:8080/api/me
```

The `open` line shows the consent page in a browser (served by the web app, `web/`'s dev server or `DISCURATOR_WEB_ROOT`); the `curl … allow` does what its Allow does.
