#!/bin/sh
# Run packaging/rpm/smoke-test.sh in a fresh container of each EL and Fedora
# release the agent's RPM is for, all at once, and print each one's output in
# turn (#1443), as packaging/deb/test-releases.sh does for the DEB. It fails
# if any does. CI's agent-rpm job runs it in buildah's image; anywhere else,
# run smoke-test.sh in a container (docs/agents/agent.md, The RPM).
#
# The releases are the supported ones: change them here, and with them those
# agent-rpm-publish uploads to and agent-rpm-registry installs on
# (.forgejo/workflows/ci-rpm.yml; a test checks that they agree) and
# docs/guide/. The oldest glibc among them is the one CI builds on (EL9's,
# ci/images/rpm-el).
#
# Usage: test-releases.sh <rpm> <rpm-version> <version>
set -eu
rpm=$(realpath "$1")
version=$2
semver=$3
packaging=$(cd "$(dirname "$0")/.." && pwd)
releases="el9 el10 fc44 fc45"
logs=$(mktemp -d)

# quay.io has both, and doesn't limit pulls as Docker Hub does.
image() {
    case "$1" in
        el*) echo "quay.io/almalinuxorg/almalinux:${1#el}" ;;
        fc*) echo "quay.io/fedora/fedora:${1#fc}" ;;
    esac
}

one() {
    # The registry doesn't answer now and then, or refuses for a moment.
    ctr=$(buildah from --quiet --retry 5 --retry-delay 10s "$(image "$1")")
    status=0
    buildah copy --quiet "$ctr" "$packaging" /packaging > /dev/null
    buildah copy --quiet "$ctr" "$rpm" "/dist/$(basename "$rpm")" > /dev/null
    buildah run "$ctr" -- /packaging/rpm/smoke-test.sh "/dist/$(basename "$rpm")" "$version" "$semver" || status=$?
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
    echo "FAIL: the RPM failed on$failed (each one's output is above)" >&2
    exit 1
fi
echo "PASS: $releases"
