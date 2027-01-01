#!/bin/sh
# Build the agent's RPM from the checked-out commit, on EL or Fedora, into the
# directory given (default: dist/ in the repository). It runs on the release
# it is built on and newer ones, so CI builds it on the oldest, EL9
# (docs/agents/agent.md, The RPM). It prints the RPM's path last.
#
# Needs rpm-build, gcc, systemd-rpm-macros and git, and rustup's cargo on the
# PATH: the build uses the toolchain rust-toolchain.toml pins, which rustup
# installs, rather than Fedora's own Rust. Crates are downloaded as usual.
#
# Uncommitted changes to tracked files are built too, so that a local build
# shows what is in the working tree.
set -eu

root=$(git rev-parse --show-toplevel)
out=${1:-$root/dist}
version=$("$root/packaging/version.sh" rpm)
semver=$("$root/packaging/version.sh" semver)
top=$(mktemp -d)
trap 'rm -rf "$top"' EXIT
mkdir -p "$top/SOURCES" "$out"

# `git stash create` makes a commit of the working tree without touching the
# stash or the index; with nothing changed it prints nothing.
tree=$(git -C "$root" stash create)
git -C "$root" archive --format=tar.gz --prefix="discurator-agent-$version/" \
    -o "$top/SOURCES/discurator-agent-$version.tar.gz" "${tree:-HEAD}" \
    LICENSE Cargo.toml Cargo.lock rust-toolchain.toml .cargo crates packaging

rpmbuild -bb --quiet \
    --define "_topdir $top" \
    --define "agent_version $version" \
    --define "agent_semver $semver" \
    "$root/packaging/rpm/discurator-agent.spec"
for rpm in "$top"/RPMS/*/*.rpm; do
    cp "$rpm" "$out/"
    echo "$out/$(basename "$rpm")"
done
