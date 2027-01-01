#!/usr/bin/env bash
# Take the user guide's screenshots again (docs/guide/images/), from a debug
# server on a fresh database with the demo, and those of a new server and its
# Users from an empty one. See docs/agents/rewrite/docs-site.md.
#
#   DATABASE_URL=postgres://discurator:discurator@127.0.0.1:55432/discurator \
#     web/guide-shots/take.sh
#
# web/demo/with-server.sh says what it needs and what it makes.
set -euo pipefail
cd "$(dirname "$0")/../.."
mkdir -p docs/guide/images
web/demo/with-server.sh crates/server/tests/fixtures/demo/seed.sql \
  npx playwright test -c guide-shots.config.ts --project=guide --pass-with-no-tests "$@"
web/demo/with-server.sh /dev/null \
  npx playwright test -c guide-shots.config.ts --project=new-server --pass-with-no-tests "$@"
echo "Took docs/guide/images/: look at each picture before committing."
