#!/usr/bin/env bash
# Records the MusicBrainz responses that tests/musicbrainz.rs serves from its
# fake MusicBrainz. Run it from anywhere; it writes next to itself:
#
#   MUSICBRAINZ_CONTACT=https://example.invalid/ crates/server/tests/fixtures/musicbrainz/record.sh
#
# MusicBrainz asks for a contact in the User-Agent: set MUSICBRAINZ_CONTACT to
# yours (a URL or an email address) when you run it. It never ends up in the
# fixtures. Requests are spaced 1.5 s apart, under MusicBrainz's 1 request/s,
# and a 503 ("busy") is retried. The inc= lists match what the server sends
# (src/musicbrainz/client.rs); when those change, change them here too and
# re-record. busy.json is the body of a real 503, written by hand: it can't
# be recorded on demand.
set -euo pipefail

cd "$(dirname "$0")"
contact=${MUSICBRAINZ_CONTACT:-https://example.invalid/}
agent="discurator-fixtures/1 ( $contact )"
base=https://musicbrainz.org/ws/2
release_inc=labels+recordings+media+discids+artist-credits+tags+genres+aliases+release-rels+release-groups+isrcs
discid_inc=artist-credits+labels+release-groups
artist_inc=aliases
# What the server asks for a release's Discogs pages, and a Discogs page's
# releases (#696; RELEASE_URLS_INC and URL_RELEASES_INC).
release_urls_inc=url-rels
url_releases_inc=release-rels

# record <file> <path and query>: saves the body, whatever the status.
record() {
    local file=$1 url="$base/$2" status
    for _ in 1 2 3 4 5; do
        status=$(curl -sS -o "$file" -w '%{http_code}' -A "$agent" -H 'Accept: application/json' "$url")
        sleep 1.5
        if [ "$status" != 503 ]; then
            echo "$status $file"
            return
        fi
        echo "503 (busy), retrying $file" >&2
        sleep 3
    done
    echo "gave up on $file" >&2
    return 1
}

# Utada Hikaru, SINGLE COLLECTION VOL.2 (JP 2010): two CDs with a disc ID
# each, in Japanese script, with a Latin transliteration pseudo-release.
record release-1d231286-61e1-45b4-8d83-a83638088cb4.json \
    "release/1d231286-61e1-45b4-8d83-a83638088cb4?fmt=json&inc=$release_inc"
# ...and that pseudo-release.
record release-31cfb8aa-35d7-4d77-ab00-40ea803ae184.json \
    "release/31cfb8aa-35d7-4d77-ab00-40ea803ae184?fmt=json&inc=$release_inc"
# Pink Floyd, The Wall (JP CD): two CDs with two disc IDs each.
record release-d4611812-e7cd-42bf-885a-b1cea9fd52bc.json \
    "release/d4611812-e7cd-42bf-885a-b1cea9fd52bc?fmt=json&inc=$release_inc"
# ...and again, with its recordings' ISRCs (#861). The three above were
# recorded before `isrcs` was asked for, as every Snapshot kept before 1.6
# was: tests serve this one as a re-fetch of a release first fetched
# without them. Re-recorded, the three have ISRCs too.
record release-d4611812-e7cd-42bf-885a-b1cea9fd52bc-isrcs.json \
    "release/d4611812-e7cd-42bf-885a-b1cea9fd52bc?fmt=json&inc=$release_inc"

# Utada Hikaru, with their aliases: names in several locales, some primary,
# plus legal names and search hints.
record artist-b539e453-c4fe-47e3-8a07-8517eac74429.json \
    "artist/b539e453-c4fe-47e3-8a07-8517eac74429?fmt=json&inc=$artist_inc"

# Pink Floyd, The Wall (GB 2012 reissue): its URL relations, one of them
# to its Discogs release (#696)...
record release-2f699239-bb45-48d3-b420-32c0fcd52972-url-rels.json \
    "release/2f699239-bb45-48d3-b420-32c0fcd52972?fmt=json&inc=$release_urls_inc"
# ...and that Discogs release's page, linked back to it.
record url-discogs-release-3430390.json \
    "url?resource=https://www.discogs.com/release/3430390&fmt=json&inc=$url_releases_inc"

# Utada Hikaru's releases, the first page of a browse (#715).
record browse-releases-b539e453-c4fe-47e3-8a07-8517eac74429.json \
    "release?artist=b539e453-c4fe-47e3-8a07-8517eac74429&limit=100&fmt=json"

# A disc ID several releases share (The Wall's first CD).
record discid-Np79JDZLQ0Phu_eAfZlSdd6jWNo-.json \
    "discid/Np79JDZLQ0Phu_eAfZlSdd6jWNo-?fmt=json&cdstubs=no&inc=$discid_inc"
# A disc ID MusicBrainz doesn't know, with that disc's table of contents:
# matched by the TOC instead.
toc=1+13+177167+150+15050+26475+41415+49030+67027+92247+105020+114405+130282+146482+165725+172120
record discid-toc.json \
    "discid/aaaaaaaaaaaaaaaaaaaaaaaaaaa-?fmt=json&cdstubs=no&inc=$discid_inc&toc=$toc"
# ...and without the TOC: not found.
record discid-not-found.json \
    "discid/aaaaaaaaaaaaaaaaaaaaaaaaaaa-?fmt=json&cdstubs=no&inc=$discid_inc"

# Searches. The server sends limit and offset too.
record search-barcode-5099902894423.json \
    "release?fmt=json&limit=25&offset=0&query=barcode:%225099902894423%22"
record search-catno-TOCT-27027.json \
    "release?fmt=json&limit=25&offset=0&query=catno:%22TOCT-27027%22"
