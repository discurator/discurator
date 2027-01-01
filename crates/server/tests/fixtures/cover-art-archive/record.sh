#!/usr/bin/env bash
# Records the Cover Art Archive listings that tests/images.rs serves from its
# fake archive. Run it from anywhere; it writes next to itself:
#
#   MUSICBRAINZ_CONTACT=https://example.invalid/ crates/server/tests/fixtures/cover-art-archive/record.sh
#
# The archive is MusicBrainz's project, so the User-Agent carries the same
# contact MusicBrainz asks for; it never ends up in the fixtures. Only the
# listings are recorded, not the images: the fake makes its own small ones.
# The archive answers each listing with a redirect to archive.org, which curl
# follows. Requests are spaced a second apart.
set -euo pipefail

cd "$(dirname "$0")"
contact=${MUSICBRAINZ_CONTACT:-https://example.invalid/}
agent="discurator-fixtures/1 ( $contact )"
base=https://coverartarchive.org

# record <file> <path>: saves the body, whatever the status.
record() {
    local file=$1 status
    status=$(curl -sSL -o "$file" -w '%{http_code}' -A "$agent" "$base/$2")
    echo "$status $file"
    sleep 1
}

# Pink Floyd, The Wall (a Japanese CD): fifteen images, of most types (Front,
# Obi, Sticker, Back, Tray, Liner, Booklet, Medium, Other), two of them
# fronts but only one the chosen front. Its image ids are numbers.
record release-c217d68b-7c08-3a14-a6f9-91f9aaeb1c1f.json release/c217d68b-7c08-3a14-a6f9-91f9aaeb1c1f
# Utada Hikaru, SINGLE COLLECTION VOL.2: one front, its id a string.
record release-1d231286-61e1-45b4-8d83-a83638088cb4.json release/1d231286-61e1-45b4-8d83-a83638088cb4
# A release without images: a 404, with an HTML body.
record not-found.html release/8e084f59-9eee-4dd1-9449-462ae7a9747f
