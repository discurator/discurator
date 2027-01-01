#!/usr/bin/env bash
# Records the Discogs responses that tests/discogs.rs serves from its fake
# Discogs. Run it from anywhere; it writes next to itself:
#
#   DISCOGS_TOKEN=… DISCOGS_CONTACT=https://example.invalid/ \
#       crates/server/tests/fixtures/discogs/record.sh
#
# Searches and the token owner's account (identity, collection folders and
# fields) need a personal access token (discogs.com → Settings → Developers);
# release lookups don't, so without DISCOGS_TOKEN only those are recorded.
# DISCOGS_RECORD=account records only the account's documents.
# The token is only ever sent to Discogs, in the Authorization header. Discogs
# asks for a User-Agent saying how to reach you: set DISCOGS_CONTACT to a URL
# or an email address. Neither ends up in the fixtures, and nor do the Discogs
# users a document names: each release's submitter and contributors, and the
# token owner's own `user_data` in search results, are taken out, and the
# account documents are anonymised: the owner is `example-user` (id 1000001),
# and its own folders are `Folder 1`, `Folder 2`, … with made-up ids.
#
# Requests are spaced 2.5 s apart, under Discogs' 25 a minute without a token.
# rate-limited.json is the body of a real 429, written by hand: it can't be
# recorded on demand.
set -euo pipefail

cd "$(dirname "$0")"
contact=${DISCOGS_CONTACT:-https://example.invalid/}
agent="discurator-fixtures/1 +$contact"
base=https://api.discogs.com
auth=()
if [ -n "${DISCOGS_TOKEN:-}" ]; then
    auth=(-H "Authorization: Discogs token=$DISCOGS_TOKEN")
fi

# record <file> <path and query>: saves the body, whatever the status, without
# the Discogs users it names.
record() {
    local file=$1 url="$base/$2" status
    status=$(curl -sS -o "$file.tmp" -w '%{http_code}' -A "$agent" \
        -H 'Accept: application/vnd.discogs.v2.discogs+json' ${auth[@]+"${auth[@]}"} "$url")
    python3 -I -c '
import json, sys
path = sys.argv[1]
with open(path + ".tmp") as f:
    document = json.load(f)
community = document.get("community")
if isinstance(community, dict):
    community.pop("submitter", None)
    community.pop("contributors", None)
for result in document.get("results", []):
    result.pop("user_data", None)
# The token owner: replaced wherever it appears.
if "username" in document and "consumer_name" in document:
    username = document["username"]
    document.update(id=1000001, username="example-user",
                    resource_url="https://api.discogs.com/users/example-user",
                    consumer_name="Example App")
    with open(".username.tmp", "w") as f:
        f.write(username)
for number, folder in enumerate(
        [f for f in document.get("folders", []) if f.get("id") not in (0, 1)], 1):
    folder.update(id=2000000 + number, name=f"Folder {number}")
for folder in document.get("folders", []):
    folder["resource_url"] = ("https://api.discogs.com/users/example-user/collection/folders/"
                              + str(folder["id"]))
with open(path, "w") as f:
    json.dump(document, f, ensure_ascii=False, indent=2)
    f.write("\n")
' "$file"
    rm "$file.tmp"
    echo "$status $file"
    sleep 2.5
}

# The token owner's account: who it is, then its collection's folders and
# fields. Their paths name the real username, which never reaches a fixture.
record_account() {
    record identity.json oauth/identity
    local username
    username=$(cat .username.tmp)
    rm .username.tmp
    record collection-folders.json "users/$username/collection/folders"
    record collection-fields.json "users/$username/collection/fields"
}
if [ "${DISCOGS_RECORD:-all}" = account ]; then
    if [ ${#auth[@]} -eq 0 ]; then
        echo "DISCOGS_TOKEN is unset: the account can't be recorded" >&2
        exit 1
    fi
    record_account
    exit 0
fi

# Pink Floyd, The Wall = ザ・ウォール (JP 2000): two CDs positioned 1-1…2-13,
# the artist credited twice joined by "=", the second time as ピンク・フロイド.
record release-7789130.json releases/7789130
# Pink Floyd, The Wall • Experience Edition (JP 2012): three CDs, the third
# with headings between its tracks.
record release-3511043.json releases/3511043
# Rage #2 (FR 2001): a compilation by Various, each track its own artist's,
# among them "Spor (2)" and The Union Underground credited without "The".
record release-1516285.json releases/1516285
# The master of both The Wall releases above, for its year (#860).
record master-11329.json masters/11329
# A release Discogs doesn't have.
record release-not-found.json releases/999999999

if [ ${#auth[@]} -eq 0 ]; then
    echo "DISCOGS_TOKEN is unset: the searches and the account aren't recorded" >&2
    exit 0
fi

record_account

# Searches. The server sends type, per_page and page too.
record search-barcode-4988006782730.json \
    "database/search?barcode=4988006782730&type=release&per_page=25&page=1"
record search-catno-TOCP-65562.json \
    "database/search?catno=TOCP-65562&type=release&per_page=25&page=1"
