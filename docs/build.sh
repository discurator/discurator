#!/bin/sh
# Build the docs site (#787): the mdBook in docs/guide/, with the API
# reference rendered from crates/server/openapi.json beside it.
#
#   docs/build.sh [<out>]     (default: docs/book)
#
# The site loads nothing from other hosts: Redoc's script is in the API
# reference's page, and REDOCLY_TELEMETRY=off keeps both the CLI and that page
# from reporting their use to Redocly.
#
# Needs mdbook (https://rust-lang.github.io/mdBook/), and npx (Node 20 or
# later) with the Redocly CLI version below, which npx fetches the first time.
# SKIP_API_REFERENCE=1 builds the book alone, with no network.
# docs/agents/rewrite/docs-site.md says how it is checked and published.
set -eu
cd "$(dirname "$0")/.."
out=${1:-docs/book}
case "$out" in /*) ;; *) out="$PWD/$out" ;; esac

REDOCLY=@redocly/cli@2.99.0

mdbook build docs --dest-dir "$out"
mkdir -p "$out/api"
cp crates/server/openapi.json "$out/api/openapi.json"
if [ -z "${SKIP_API_REFERENCE:-}" ]; then
    REDOCLY_TELEMETRY=off npx --yes "$REDOCLY" build-docs crates/server/openapi.json --inlineBundle \
        --template docs/theme/reference.hbs \
        --output "$out/api/openapi.html" --title "Discurator API reference" > /dev/null
    # What that template names: the site's colours and fonts, in Redoc's words.
    cat docs/theme/colours.css docs/theme/reference.css > "$out/api/reference.css"
    cp docs/theme/favicon.svg "$out/api/favicon.svg"
fi
echo "Built the docs site into $out"
