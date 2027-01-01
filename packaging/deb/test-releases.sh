#!/bin/sh
# Run packaging/deb/smoke-test.sh in a fresh container of each Debian and
# Ubuntu release the agent's DEB is for, all at once, and print each one's
# output in turn (#830). It fails if any does. CI's agent-deb-test job runs
# it in buildah's image; anywhere else, run smoke-test.sh in a container
# (docs/agents/agent.md, The DEB).
#
# The releases are the supported Debian ones and Ubuntu's LTS ones: change
# them here, and docs/guide/ with them. The oldest glibc among them is the
# one CI builds on (ci/images/deb).
#
# Usage: test-releases.sh <deb> <deb-version> <version>
set -eu
deb=$(realpath "$1")
version=$2
semver=$3
packaging=$(cd "$(dirname "$0")/.." && pwd)
releases="ubuntu:22.04 debian:12 ubuntu:24.04 debian:13 ubuntu:26.04"
logs=$(mktemp -d)

one() {
    release=$1
    # Docker Hub doesn't answer now and then, or refuses for a moment.
    ctr=$(buildah from --quiet --retry 5 --retry-delay 10s "docker.io/library/$release")
    status=0
    buildah copy --quiet "$ctr" "$packaging" /packaging > /dev/null
    buildah copy --quiet "$ctr" "$deb" "/dist/$(basename "$deb")" > /dev/null
    buildah run "$ctr" -- /packaging/deb/smoke-test.sh "/dist/$(basename "$deb")" "$version" "$semver" || status=$?
    buildah rm "$ctr" > /dev/null || true
    return "$status"
}

pids=""
for release in $releases; do
    ( set -e; one "$release" ) > "$logs/$release" 2>&1 &
    pids="$pids $release=$!"
done
failed=""
for entry in $pids; do
    release=${entry%=*}
    result=passed
    wait "${entry##*=}" || { result=FAILED; failed="$failed $release"; }
    echo "=================== $release: $result"
    cat "$logs/$release"
done
rm -rf "$logs"
if [ -n "$failed" ]; then
    echo "FAIL: the DEB failed on$failed (each one's output is above)" >&2
    exit 1
fi
echo "PASS: $releases"
