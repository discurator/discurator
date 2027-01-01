#!/bin/sh
# Install the agent's RPM from the D6 package repository with dnf, on this
# Fedora or EL (AlmaLinux 9 or 10) machine or container (as root), the way
# "An Agent" in deploy/README.md tells an admin to: a repository file,
# `dnf install`. CI's agent-rpm-registry job runs it in a fresh container
# (#133).
#
# Usage: registry-install.sh <server> <rpm-version> <release|dev>
#
# <server> is the package repository's address, which CI's job passes as
# PKG_URL (#954). Inside the D6 networks it needs no credentials, and its
# certificate is from the D6 FreeIPA CA, which this machine must trust
# (CI's job adds it to the container's trust store). The `discurator`
# project has a channel for each kind of build, and in it a repository for
# each release, its dist: fc44, fc45, el9, el10, each with the same RPM
# (#1443). The repository file names the dist with dnf's $releasever. The
# last argument is the channel the version
# went into (#550): `release` for `stable`, which main publishes releases
# to, through the release repository file, discurator.repo; `dev` for
# `dev`, through the second repository file a machine that follows dev adds,
# discurator-dev.repo. Only that one file is written, so the version can
# only come from that channel.
#
# The repository signs each package and its metadata with the D6 packages
# key, so dnf checks both (gpgcheck=1, repo_gpgcheck=1), and imports the key
# from the server the first time.
set -eu
server=${1%/}
version=$2
channel=${3:-}
. "$(dirname "$0")/dnf-install.sh"

fail() {
    echo "FAIL: $*" >&2
    exit 1
}

# Which family and release this is: rpm leaves the other family's macro
# unexpanded.
fedora=$(rpm -E %fedora)
rhel=$(rpm -E %rhel)
case "$fedora" in
    [0-9]*) family=fedora number=$fedora ;;
    *)
        case "$rhel" in
            [0-9]*) family=el number=$rhel ;;
            *) fail "this is neither Fedora nor Enterprise Linux" ;;
        esac
        ;;
esac

# The repository file and its channel, as deploy/README.md has them.
case "$channel" in
    release) id=discurator name=Discurator path=stable ;;
    dev) id=discurator-dev name='Discurator (dev builds)' path=dev ;;
    *) fail "the channel is '$channel', neither release nor dev" ;;
esac
case "$family" in
    fedora) dist='fc' ;;
    el) dist='el' ;;
esac
repo=/etc/yum.repos.d/$id.repo
baseurl=$server/discurator/$path/rpm/$dist


trap 'rm -f "$repo"' EXIT
printf '%s\n' \
    "[$id]" \
    "name=$name" \
    "baseurl=$baseurl\$releasever/" \
    'enabled=1' \
    'gpgcheck=1' \
    'repo_gpgcheck=1' \
    "gpgkey=$server/keys/d6-packages.asc" > "$repo"

# A real machine has systemd, so the package's scriptlets run as they would
# there (as in smoke-test.sh).
dnf_install systemd util-linux

# The repository may take a moment to list a package it was just sent.
for attempt in 1 2 3 4 5 6; do
    if dnf install -y --refresh "discurator-agent-$version"; then
        break
    fi
    [ "$attempt" -lt 6 ] || fail "dnf couldn't install discurator-agent-$version from $baseurl$number/"
    sleep 10
done

installed=$(rpm -q --qf '%{VERSION}' discurator-agent)
[ "$installed" = "$version" ] || fail "installed $installed, expected $version"
# The one RPM for every release, not one from before #1443.
release=$(rpm -q --qf '%{RELEASE}' discurator-agent)
case "$release" in
    *[!0-9]*) fail "installed release $release, which is for one release only" ;;
esac
echo "ok: installed discurator-agent $installed-$release from $baseurl$number/"
