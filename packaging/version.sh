#!/bin/sh
# The version of the builds (crates/, and the image) for the checked-out
# commit, in the spelling a consumer needs. Usage: version.sh [semver|rpm|deb|tag]
#
# The base is the workspace version in Cargo.toml, never a git tag (the 0.x
# tags before 1.0.0 are the old app's):
#
# - A release version (1.0.0) is printed as is.
# - A development version (1.0.0-dev) gets the number of commits in the
#   history and the commit's hash: 1.0.0-dev.160+g1a2b3c4. The count only
#   grows along dev, so each dev build orders after the one before it, and
#   before the release it leads up to.
#
# Spellings:
#
# - semver (default): 1.0.0-dev.160+g1a2b3c4, what `--version`, /healthz and
#   the agent's hello report (DISCURATOR_VERSION at build time).
# - rpm: 1.0.0~dev.160.g1a2b3c4. `~` sorts before 1.0.0, and still after the
#   0.0.0^dev.<n> builds made before this script existed.
# - deb: the same as rpm's. dpkg sorts `~` the same way.
# - tag: 1.0.0-dev.160.g1a2b3c4, for the image's tags, which can't hold
#   a `+`.
#
# A development version needs the full history (not a shallow clone).
set -eu

format=${1:-semver}
root=$(git rev-parse --show-toplevel)

# The `version` under [workspace.package].
base=$(awk '
    /^\[/ { section = $0 }
    section == "[workspace.package]" && $1 == "version" {
        gsub(/[" ]/, "", $3); print $3; exit
    }' "$root/Cargo.toml")
[ -n "$base" ] || { echo "no [workspace.package] version in Cargo.toml" >&2; exit 1; }

case "$base" in
    *-*)
        count=$(git -C "$root" rev-list --count HEAD)
        hash=$(git -C "$root" rev-parse --short HEAD)
        semver="$base.$count+g$hash"
        ;;
    *)
        semver=$base
        ;;
esac

case "$format" in
    semver) echo "$semver" ;;
    rpm | deb) echo "$semver" | tr -- '-+' '~.' ;;
    tag) echo "$semver" | tr -- '+' '.' ;;
    *) echo "usage: version.sh [semver|rpm|deb|tag]" >&2; exit 2 ;;
esac
