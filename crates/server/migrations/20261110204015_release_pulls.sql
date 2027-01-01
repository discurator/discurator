-- Which Snapshot each of a Release's fields was last pulled from.

-- The fields of a Release that can be pulled from a source.
CREATE TYPE release_field AS ENUM (
    'title',
    'artist_credit',
    'date',
    'label',
    'catalogue_number',
    'barcode',
    'country',
    'genre',
    'tracklist'
);

-- So a pull can reference a snapshot of its own Release only.
ALTER TABLE source_snapshots
    ADD CONSTRAINT source_snapshots_release UNIQUE (id, release_id);

-- The latest pull of each field: which snapshot (so which source and
-- external id) its value came from, and when. Comparing that snapshot with
-- the newest one of the same source shows whether the field changed
-- upstream since. A field the Release never pulled has no row; editing a
-- field locally doesn't remove it.
CREATE TABLE release_pulls (
    release_id bigint NOT NULL REFERENCES releases ON DELETE CASCADE,
    field release_field NOT NULL,
    snapshot_id bigint NOT NULL,
    pulled_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (release_id, field),
    FOREIGN KEY (snapshot_id, release_id)
        REFERENCES source_snapshots (id, release_id) ON DELETE CASCADE
);
CREATE INDEX release_pulls_snapshot ON release_pulls (snapshot_id);
