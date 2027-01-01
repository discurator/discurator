#!/bin/sh
# Connect the installed agent (the RPM's or the DEB's, on this machine or
# container, as root) to a server, the way docs/guide/agent/ tells an admin
# to, and see its Agent come online. CI's agent-rpm-registry and
# agent-deb-registry jobs run it after their registry-install.sh (#133, #1432).
#
# Usage: connect-test.sh <discurator-server binary>
#
# The server must be a debug build, so that this can register the Agent
# through the dev sign-in: run it with DISCURATOR_DEV_SIGN_IN=true and
# DISCURATOR_DATABASE_URL set. It listens on 127.0.0.1:8080. The agent runs
# as its service user with the installed configuration, given the server
# and the Agent's token the way an admin would. There is no systemd in a
# container, so it is started by hand, as "Running it by hand" says (with
# setpriv rather than runuser).
set -eu
server_bin=$1
base=http://127.0.0.1:8080
work=$(mktemp -d)
server=""
agent=""

fail() {
    echo "FAIL: $*" >&2
    exit 1
}
finish() {
    status=$?
    for pid in $agent $server; do
        kill "$pid" 2> /dev/null || true
    done
    if [ "$status" -ne 0 ]; then
        for log in server agent; do
            [ -f "$work/$log.log" ] || continue
            echo "--- the $log's log"
            cat "$work/$log.log"
        done
    fi
    rm -rf "$work"
    exit "$status"
}
trap finish EXIT

"$server_bin" > "$work/server.log" 2>&1 &
server=$!
for _ in $(seq 60); do
    kill -0 "$server" 2> /dev/null || fail "the server stopped"
    curl -fs "$base/healthz" > /dev/null && break
    sleep 1
done
curl -fsS "$base/healthz"
echo

# Register the Agent, as an Administrator (registering is Administrator-only,
# #193). The response holds its token, which is never printed.
curl -fsS -D "$work/signed-in" -X POST -H 'content-type: application/json' \
    -d '{"subject": "ci", "name": "CI", "is_admin": true}' "$base/api/auth/dev-login" > /dev/null
# The session cookie is Secure, which EL9's curl (7.76) neither keeps in a
# cookie jar nor sends over plain http://127.0.0.1 (#488). So it is taken
# from the sign-in's Set-Cookie and sent as a header, from a file: every curl
# sends that, and the value is in no process's arguments.
session=$(tr -d '\r' < "$work/signed-in" \
    | sed -n 's/^[Ss]et-[Cc]ookie: *discurator_session=\([^;]*\).*/\1/p' | head -n 1)
[ -n "$session" ] || fail "the dev sign-in set no session cookie"
printf 'Cookie: discurator_session=%s\n' "$session" > "$work/cookie"
curl -fsS -H @"$work/cookie" -X POST -H 'content-type: application/json' \
    -d '{"name": "ci-registry"}' "$base/api/agents" > "$work/registered.json"
id=$(grep -o '"id":[0-9]*' "$work/registered.json" | head -n 1 | cut -d: -f2)
token=$(grep -o '"token":"dsa_[^"]*"' "$work/registered.json" | cut -d'"' -f4)
[ -n "$id" ] && [ -n "$token" ] || fail "registering the Agent didn't give its id and token"
echo "ok: registered Agent $id"

# The admin's two edits: the token into the token file the package installed
# (writing it keeps its owner and mode), and the server into config.toml.
printf '%s\n' "$token" > /etc/discurator-agent/token
sed -i "s|^#server = .*|server = \"$base\"|" /etc/discurator-agent/config.toml
grep -qx "server = \"$base\"" /etc/discurator-agent/config.toml \
    || fail "config.toml has no #server line to set"

# setpriv execs the agent as its user, so the signal below reaches the agent
# itself and its exit status is the agent's (runuser would stay in between).
setpriv --reuid=discurator-agent --regid=discurator-agent --init-groups \
    discurator-agent > "$work/agent.log" 2>&1 &
agent=$!
online=""
for _ in $(seq 60); do
    kill -0 "$agent" 2> /dev/null || fail "the agent stopped"
    if curl -fsS -H @"$work/cookie" "$base/api/agents/$id" | grep -qF '"online":true'; then
        online=1
        break
    fi
    sleep 1
done
[ -n "$online" ] || fail "Agent $id didn't come online within a minute"
echo "ok: Agent $id is online"
# The server counts the Agent online once it sends the welcome, and the agent
# logs that it connected only once it has read it, so the line can come a
# moment after `online` (#1123): wait for it as for `online`.
logged=""
for _ in $(seq 20); do
    if grep -E 'connected.*ci-registry' "$work/agent.log"; then
        logged=1
        break
    fi
    kill -0 "$agent" 2> /dev/null || fail "the agent stopped"
    sleep 0.5
done
[ -n "$logged" ] || fail "the agent didn't log that it connected within 10 seconds"

# SIGTERM closes the WebSocket normally and exits 0 (The service, agent.md).
kill "$agent"
status=0
wait "$agent" || status=$?
agent=""
[ "$status" -eq 0 ] || fail "the agent exited with $status on SIGTERM"
echo "ok: the agent stopped cleanly"
echo "PASS"
