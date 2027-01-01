#!/bin/sh
# Build the agent's DEB from the checked-out commit, on Debian or Ubuntu,
# into the directory given (default: dist/ in the repository). It runs on
# the release it is built on and newer ones, so CI builds it on the oldest
# (docs/agents/agent.md, The DEB). It prints the DEB's path last.
#
# Needs build-essential, debhelper and git, and rustup's cargo on the PATH:
# as packaging/rpm/build.sh, it uses the toolchain rust-toolchain.toml pins,
# and crates are downloaded as usual.
#
# Uncommitted changes to tracked files are built too, so that a local build
# shows what is in the working tree.
set -eu

root=$(git rev-parse --show-toplevel)
out=${1:-$root/dist}
version=$("$root/packaging/version.sh" deb)
semver=$("$root/packaging/version.sh" semver)
top=$(mktemp -d)
trap 'rm -rf "$top"' EXIT
mkdir -p "$top/source" "$out"

# As in packaging/rpm/build.sh: a commit of the working tree, without
# touching the stash or the index.
tree=$(git -C "$root" stash create)
git -C "$root" archive "${tree:-HEAD}" \
    LICENSE Cargo.toml Cargo.lock rust-toolchain.toml .cargo crates packaging \
    | tar -x -C "$top/source"
cd "$top/source"
mv packaging/deb/debian debian

cat > debian/changelog <<EOF
discurator-agent ($version) unstable; urgency=medium

  * Discurator $semver: https://discurator.org

 -- The Discurator contributors <contributors@discurator.invalid>  $(git -C "$root" log -1 --format=%cD)
EOF

# LICENSE as copyright's License field: its text without the title and the
# copyright line, which goes in Copyright, indented, with ` .` for each
# empty line.
copyright=$(sed -n 's/^Copyright ([cC]) //p' LICENSE)
[ -n "$copyright" ] || { echo "LICENSE has no copyright line" >&2; exit 1; }
sed -e '1,/^Copyright/d' LICENSE | sed -e '1{/^$/d;}' -e 's/^$/./' -e 's/^/ /' > "$top/license"
sed -i -e "s|@COPYRIGHT@|$copyright|" -e "/^@LICENSE@\$/{r $top/license
d;}" debian/copyright

# Its output goes to stderr: stdout is for the path.
AGENT_SEMVER=$semver dpkg-buildpackage --build=binary --no-sign >&2
for deb in "$top"/*.deb; do
    cp "$deb" "$out/"
    echo "$out/$(basename "$deb")"
done
