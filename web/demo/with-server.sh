#!/usr/bin/env bash
# Run a command against a debug server of its own, on a fresh database with a
# seed in it, and take both away again, for scripts that take screenshots of
# the demo (crates/server/tests/fixtures/demo/README.md).
#
#   DATABASE_URL=postgres://discurator:discurator@127.0.0.1:55432/discurator \
#     web/demo/with-server.sh crates/server/tests/fixtures/demo/seed.sql <command> [args…]
#
# DATABASE_URL names a PostgreSQL server where the user may create
# databases, as the tests' does. The script makes a database of its own on
# it (SHOTS_DATABASE, discurator_shots by default), dropping one left from an
# earlier run, and drops it again at the end. It builds the server and the
# web app first. SHOTS_SERVER_PORT (18490) and SHOTS_WEB_PORT (4190) move the
# server and the web app off ports another session uses. The server gets a
# throwaway secret key, so that linking a Collection to Discogs is offered.
# With /dev/null as the seed, the server is new and empty.
#
# The command runs in web/, with DISCURATOR_API (the server's URL),
# DISCURATOR_WEB_PORT, DEMO_DATABASE_URL (its database) and DEMO_SERVER_LOG (a
# file with its log, which has a new server's Setup code) set. All of it
# needs psql, cargo, npm, openssl, and Playwright's Chromium (npx --prefix web
# playwright install chromium).
set -euo pipefail

root=$(cd "$(dirname "$0")/../.." && pwd)
: "${DATABASE_URL:?DATABASE_URL must name a PostgreSQL server where databases can be made}"
seed=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
shift
database=${SHOTS_DATABASE:-discurator_shots}
server_port=${SHOTS_SERVER_PORT:-18490}
web_port=${SHOTS_WEB_PORT:-4190}
# The same server, with the database part of the URL replaced.
base=${DATABASE_URL%/*}
url="$base/$database"
admin="$base/postgres"

for port in "$server_port" "$web_port"; do
  if (echo >"/dev/tcp/127.0.0.1/$port") 2>/dev/null; then
    echo "with-server.sh: port $port is in use; set SHOTS_SERVER_PORT or SHOTS_WEB_PORT" >&2
    exit 1
  fi
done

data=$(mktemp -d)
log="$data/server.log"
server_pid=
cleanup() {
  if [ -n "$server_pid" ]; then kill "$server_pid" 2>/dev/null || true; wait "$server_pid" 2>/dev/null || true; fi
  psql "$admin" -q -c "DROP DATABASE IF EXISTS $database" >/dev/null 2>&1 || true
  rm -rf "$data"
}
trap cleanup EXIT

echo "Making the database $database"
psql "$admin" -q -v ON_ERROR_STOP=1 -c "DROP DATABASE IF EXISTS $database" -c "CREATE DATABASE $database"

echo "Building the server and the web app"
cargo build --manifest-path "$root/Cargo.toml" -p discurator-server --quiet
npm --prefix "$root/web" run build --silent

echo "Starting the server on 127.0.0.1:$server_port"
DISCURATOR_DATABASE_URL=$url DISCURATOR_LISTEN=127.0.0.1:$server_port \
  DISCURATOR_DEV_SIGN_IN=true DISCURATOR_DATA_DIR="$data" \
  DISCURATOR_SECRET_KEY="$(openssl rand -base64 32)" \
  "$root/target/debug/discurator-server" >"$log" 2>&1 &
server_pid=$!
for _ in $(seq 60); do
  curl -fs "http://127.0.0.1:$server_port/healthz" >/dev/null && break
  if ! kill -0 "$server_pid" 2>/dev/null; then cat "$log" >&2; exit 1; fi
  sleep 1
done
curl -fs "http://127.0.0.1:$server_port/healthz" >/dev/null || { cat "$log" >&2; exit 1; }

# The server has migrated the database by now.
echo "Loading $(basename "$(dirname "$seed")")/$(basename "$seed")"
psql "$url" -q -v ON_ERROR_STOP=1 -f "$seed"

cd "$root/web"
DISCURATOR_API=http://127.0.0.1:$server_port DISCURATOR_WEB_PORT=$web_port DEMO_DATABASE_URL=$url \
  DEMO_SERVER_LOG=$log "$@"
