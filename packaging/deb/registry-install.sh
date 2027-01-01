#!/bin/sh
# Install the agent's DEB from the D6 package repository with apt, on this
# Debian or Ubuntu machine or container (as root), the way deploy/README.md
# tells an admin to: the channel's source file, `apt update`, `apt install`.
# CI's agent-deb-registry job runs it in a fresh container (#1432), as
# agent-rpm-registry runs packaging/rpm/registry-install.sh.
#
# Usage: registry-install.sh <server> <deb-version> <release|dev>
#
# <server> is the package repository's address, which CI's job passes as
# PKG_URL (#954). Inside the D6 networks it needs no credentials, and its
# certificate is from the D6 FreeIPA CA, which this machine must trust (CI's
# job adds it). It serves a ready-made source file for each channel, with the
# D6 packages key in it, which apt checks the repository's metadata with. The
# last argument is the channel the version went into: `release` for `stable`,
# whose source file is discurator.sources; `dev` for `dev`, whose file,
# discurator-dev.sources, a machine that follows dev adds. Only that one file
# is written, so the version can only come from that channel.
#
# It needs curl and ca-certificates.
set -eu
server=${1%/}
version=$2
channel=${3:-}
export DEBIAN_FRONTEND=noninteractive

fail() {
    echo "FAIL: $*" >&2
    exit 1
}
# apt retries a mirror that doesn't answer for a moment.
apt() { apt-get -q -o Acquire::Retries=5 -o Dpkg::Use-Pty=0 "$@"; }

# The source file and its channel, as deploy/README.md has them.
case "$channel" in
    release) id=discurator path=stable ;;
    dev) id=discurator-dev path=dev ;;
    *) fail "the channel is '$channel', neither release nor dev" ;;
esac
sources=/etc/apt/sources.list.d/$id.sources

# A real machine has systemd, so the package's scripts run as they would
# there (as in smoke-test.sh).
apt update > /dev/null
apt install -y --no-install-recommends systemd util-linux > /dev/null

trap 'rm -f "$sources"' EXIT
curl -fsSL --retry 5 --retry-connrefused -o "$sources" "$server/discurator/$path-any.sources"
cat "$sources"
grep -q "^URIs: .*/discurator/$path/deb/\$" "$sources" || fail "the source file isn't the $path channel's"

# The repository may take a moment to list a package it was just sent.
for attempt in 1 2 3 4 5 6; do
    if apt update && apt install -y "discurator-agent=$version"; then
        break
    fi
    [ "$attempt" -lt 6 ] || fail "apt couldn't install discurator-agent $version from $server/discurator/$path/deb/"
    sleep 10
done

apt-cache policy discurator-agent
installed=$(dpkg-query -W -f '${db:Status-Status} ${Version}' discurator-agent)
[ "$installed" = "installed $version" ] || fail "dpkg says \"$installed\", expected \"installed $version\""
. /etc/os-release
echo "ok: installed discurator-agent $version on $PRETTY_NAME from $server/discurator/$path/deb/"
