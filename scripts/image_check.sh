#!/bin/sh
# Start the image (Dockerfile) against PostgreSQL and check it as the
# release build it is (#133):
#
# - with DISCURATOR_DEV_SIGN_IN set it refuses to start (#22);
# - otherwise it starts, applies the migrations, and /healthz reports the
#   database ok and the version given (#25);
# - it serves the web app: index.html at / and for a client-side route, and
#   the assets index.html names, in Brotli or gzip when asked (#1324);
# - neither the web app's files nor the server's program name a private host:
#   the public image is this one (#1446);
# - it has no dev sign-in route: POST /api/auth/dev-login answers 404.
# - it has a health check, `discurator-server healthcheck`, which passes while
#   the server is up and fails once it is stopped (#192).
#
# Usage: image_check.sh <image> <database URL> [<version>]
#
# Runs the image with buildah, as CI's image job does. With chroot
# isolation (BUILDAH_ISOLATION=chroot) the server shares this machine's
# network, so it must reach the database at the URL given, and it listens on
# port 8080 here. The DISCURATOR_OIDC_* settings are placeholders: the
# provider is only contacted when someone signs in (docs/agents/image.md).
set -eu
image=$1
database_url=$2
version=${3:-}
base=http://127.0.0.1:8080
log=$(mktemp)

fail() {
    echo "FAIL: $*" >&2
    exit 1
}

ctr=$(buildah from "$image")
server=""
finish() {
    status=$?
    if [ -n "$server" ]; then
        kill "$server" 2> /dev/null || true
        wait "$server" 2> /dev/null || true
    fi
    if [ "$status" -ne 0 ]; then
        echo "--- the server's log"
        cat "$log"
    fi
    buildah rm "$ctr" > /dev/null || true
    rm -f "$log"
    exit "$status"
}
trap finish EXIT

buildah config \
    --env DISCURATOR_DATABASE_URL="$database_url" \
    --env DISCURATOR_OIDC_ISSUER=https://auth.example/application/o/discurator/ \
    --env DISCURATOR_OIDC_CLIENT_ID=discurator \
    --env DISCURATOR_OIDC_CLIENT_SECRET=unused \
    --env DISCURATOR_OIDC_REDIRECT_URL=$base/api/auth/callback \
    --env DISCURATOR_OIDC_REQUIRED_GROUP=discurator-users \
    "$ctr"

# 1. No dev sign-in in a release build: it refuses to start with it set.
status=0
output=$(buildah run --env DISCURATOR_DEV_SIGN_IN=true "$ctr" -- discurator-server serve 2>&1) \
    || status=$?
echo "$output"
[ "$status" -ne 0 ] || fail "it started with DISCURATOR_DEV_SIGN_IN=true"
echo "$output" | grep -qF "release builds have no dev sign-in" \
    || fail "it didn't say release builds have no dev sign-in"
echo "ok: it refuses to start with DISCURATOR_DEV_SIGN_IN=true (status $status)"

# 2. It starts against the database. Its entrypoint is `discurator-server
# serve`; `buildah run` runs the command given, as the image's user.
buildah run "$ctr" -- discurator-server serve > "$log" 2>&1 &
server=$!
health=""
for _ in $(seq 120); do
    kill -0 "$server" 2> /dev/null || fail "the server stopped"
    health=$(curl -fsS "$base/healthz" 2> /dev/null) && break
    sleep 1
done
[ -n "$health" ] || fail "/healthz didn't answer within two minutes"
echo "/healthz: $health"
echo "$health" | grep -qF '"database":"ok"' || fail "/healthz doesn't report the database ok"
if [ -n "$version" ]; then
    echo "$health" | grep -qF "\"version\":\"$version\"" || fail "/healthz doesn't report $version"
fi
echo "ok: it started against PostgreSQL"

# The health check. buildah doesn't run health checks, so this checks the
# image has the one Dockerfile gives (an image in the OCI format has
# none) and runs its command beside the server.
healthcheck=$(buildah inspect --type image --format '{{json .Docker.Config.Healthcheck.Test}}' "$image")
[ "$healthcheck" = '["CMD","discurator-server","healthcheck"]' ] \
    || fail "the image's health check is $healthcheck, not discurator-server healthcheck"
buildah run "$ctr" -- discurator-server healthcheck > /dev/null || fail "the health check failed"
echo "ok: the image has a health check, and it passes"

# 3. The web app.
index=$(curl -fsS "$base/")
echo "$index" | grep -qi '<!doctype html>' || fail "/ isn't an HTML page"
asset=$(echo "$index" | grep -o '/assets/[^"]*\.js' | head -n 1)
[ -n "$asset" ] || fail "index.html names no script under /assets/"
type=$(curl -fsS -o /dev/null -w '%{content_type}' "$base$asset") || fail "$asset didn't load"
echo "$type" | grep -q javascript || fail "$asset is $type, not JavaScript"
echo "ok: / is the web app, and $asset loads as $type"
for encoding in br gzip; do
    headers=$(curl -fsS -o /dev/null -D - -H "Accept-Encoding: $encoding" "$base$asset" | tr -d '\r')
    echo "$headers" | grep -qix "content-encoding: $encoding" || fail "$asset isn't sent in $encoding"
    echo "$headers" | grep -qix "content-type: $type" || fail "$asset in $encoding isn't $type"
    echo "$headers" | grep -qix "vary: accept-encoding" || fail "$asset in $encoding has no Vary"
done
echo "ok: $asset is sent in Brotli and in gzip"
[ "$(curl -fsS "$base/releases")" = "$index" ] || fail "/releases isn't index.html"
echo "ok: a client-side route gets index.html"

# A private host's name, in any file as it's served uncompressed.
status=0
found=$(buildah run "$ctr" -- sh -c \
    'grep -rlaE "d6\.fi" "$DISCURATOR_WEB_ROOT" "$(command -v discurator-server)"') || status=$?
[ "$status" -ne 0 ] || fail "these name a private host: $found"
[ "$status" -eq 1 ] || fail "the search for private hosts failed (status $status)"
echo "ok: neither the web app nor the server names a private host"

# 4. No dev sign-in route.
status=$(curl -sS -o /dev/null -w '%{http_code}' -X POST -H 'content-type: application/json' \
    -d '{}' "$base/api/auth/dev-login")
[ "$status" = 404 ] || fail "POST /api/auth/dev-login answered $status, expected 404"
echo "ok: POST /api/auth/dev-login answers 404"

# 5. The health check fails once the server has stopped.
kill "$server"
wait "$server" 2> /dev/null || true
server=""
if buildah run "$ctr" -- discurator-server healthcheck --timeout 2 > /dev/null 2>&1; then
    fail "the health check passed with the server stopped"
fi
echo "ok: the health check fails with the server stopped"
echo "PASS"
