-- What MusicBrainz and Discogs said about Releases, as fetched.

-- Where Release metadata comes from.
CREATE TYPE metadata_source AS ENUM ('musicbrainz', 'discogs');

-- One document a source answered for a Release, as it came: the
-- MusicBrainz release a Release is linked to, or one of its
-- pseudo-releases, or the Discogs release. A Release's fields are owned
-- locally once filled; these are kept so that what changed upstream since
-- can be shown.
--
-- History, not only the latest: fetching again stores a new row only when
-- the document changed, and otherwise moves `checked_at` on the newest one.
-- So the rows for one (release, source, external id) are its distinct
-- versions, oldest first by `fetched_at`.
CREATE TABLE source_snapshots (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    release_id bigint NOT NULL REFERENCES releases ON DELETE CASCADE,
    source metadata_source NOT NULL,
    -- The source's own ID for what was fetched: a MusicBrainz release's
    -- UUID, a Discogs release's number, as text.
    external_id text NOT NULL CHECK (external_id <> ''),
    payload jsonb NOT NULL,
    -- When this version was first fetched.
    fetched_at timestamptz NOT NULL DEFAULT now(),
    -- When it was last fetched and found unchanged.
    checked_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX source_snapshots_versions
    ON source_snapshots (release_id, source, external_id, fetched_at DESC, id DESC);
