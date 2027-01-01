#!/bin/sh
# Create a migration for the 1.0 server (#294):
#
#   scripts/new_migration.sh <name>
#
# Creates crates/server/migrations/<UTC now as %Y%m%d%H%M%S>_<name>.sql and
# prints its path. The only way to add one (docs/agents/rewrite/migrations.md):
# two sessions then share a version only if they create one in
# the same second, which scripts/migration_check.py catches at the next push.
# While a migration on dev is dated later than now (those from before #294
# stay as they are), the version is instead a random few seconds after it.
# scripts/migration_check.py --new does the work.
set -eu
if [ "$#" -ne 1 ]; then
    echo "usage: $0 <name>   (lower case, words joined by _)" >&2
    exit 2
fi
exec python3 "$(dirname "$0")/migration_check.py" --new "$1"
