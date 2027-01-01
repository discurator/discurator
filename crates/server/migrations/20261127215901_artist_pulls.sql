-- Pulling an Artist's details from its Snapshots (#868, ADR 0020): which
-- Snapshot each field was last pulled from, as `release_pulls` keeps a
-- Release's, so "changed upstream" compares the source's value then with
-- now, and that Snapshot stays while it is.
CREATE TYPE artist_field AS ENUM (
    'sort_name', 'artist_type', 'area', 'country', 'begin_date', 'end_date', 'disambiguation'
);

CREATE TABLE artist_pulls (
    artist_id bigint NOT NULL REFERENCES artists ON DELETE CASCADE,
    field artist_field NOT NULL,
    snapshot_id bigint NOT NULL,
    pulled_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (artist_id, field),
    -- One of the Artist's own Snapshots; deleting it is refused while a
    -- field was pulled from it (`artist_snapshots::delete`).
    FOREIGN KEY (snapshot_id, artist_id) REFERENCES artist_snapshots (id, artist_id)
);
