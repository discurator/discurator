-- Releases, their Media (the discs as published) and their Tracks.

-- A published edition of an album: Discurator's own record of it, linked to
-- at most one MusicBrainz release and at most one Discogs release. The
-- fields may be filled from either, but are owned here: nothing overwrites
-- them later.
CREATE TABLE releases (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    title_id bigint NOT NULL UNIQUE REFERENCES texts,
    artist_credit_id bigint NOT NULL UNIQUE REFERENCES artist_credits,
    -- 'YYYY', 'YYYY-MM' or 'YYYY-MM-DD', at the precision known. The server
    -- checks that it is a real date; as text it sorts chronologically, a
    -- year before any date within it.
    date text CHECK (date ~ '^[0-9]{4}(-[0-9]{2}(-[0-9]{2})?)?$'),
    -- One label and its catalogue number, as printed. Plain strings for now:
    -- see `releases.rs`.
    label text CHECK (label <> ''),
    catalogue_number text CHECK (catalogue_number <> ''),
    barcode text CHECK (barcode <> ''),
    -- An ISO 3166-1 alpha-2 code, or one of MusicBrainz's X codes such as XW
    -- (worldwide) and XE (Europe).
    country text CHECK (country ~ '^[A-Z]{2}$'),
    genre text CHECK (genre <> ''),
    notes text CHECK (notes <> ''),
    musicbrainz_id uuid,
    discogs_id bigint CHECK (discogs_id > 0),
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE TRIGGER releases_delete_texts
    AFTER DELETE OR UPDATE OF title_id ON releases
    FOR EACH ROW EXECUTE FUNCTION delete_owned_texts('title_id');
CREATE TRIGGER releases_delete_artist_credits
    AFTER DELETE OR UPDATE OF artist_credit_id ON releases
    FOR EACH ROW EXECUTE FUNCTION delete_owned_artist_credits('artist_credit_id');
-- One Release per MusicBrainz or Discogs release. NULLs don't clash.
CREATE UNIQUE INDEX releases_musicbrainz_id ON releases (musicbrainz_id);
CREATE UNIQUE INDEX releases_discogs_id ON releases (discogs_id);

-- One disc of a Release as published. Its id stays the same across edits of
-- the Release, because Discs (the physical ones in Copies) will reference it.
CREATE TABLE media (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    release_id bigint NOT NULL REFERENCES releases ON DELETE CASCADE,
    -- 1, 2, 3, … within the Release, with no gaps.
    position smallint NOT NULL CHECK (position >= 1),
    -- Such as "Bonus Disc"; NULL when it has none of its own.
    title_id bigint UNIQUE REFERENCES texts,
    -- The MusicBrainz disc ID of its table of contents: 28 characters of
    -- MusicBrainz's base64 alphabet.
    disc_id text CHECK (disc_id ~ '^[A-Za-z0-9._]{27}-$'),
    -- Deferred, so an edit can swap two Media's positions.
    CONSTRAINT media_position UNIQUE (release_id, position) DEFERRABLE INITIALLY DEFERRED
);
CREATE TRIGGER media_delete_texts
    AFTER DELETE OR UPDATE OF title_id ON media
    FOR EACH ROW EXECUTE FUNCTION delete_owned_texts('title_id');
-- Ripping looks a Disc's Medium up by its disc ID. Not unique: pressings of
-- different Releases can share a table of contents.
CREATE INDEX media_disc_id ON media (disc_id);

-- One entry in a Medium's tracklist. Its id stays the same across edits of
-- the Release, like a Medium's.
CREATE TABLE tracks (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    medium_id bigint NOT NULL REFERENCES media ON DELETE CASCADE,
    -- 1, 2, 3, … within the Medium, with no gaps.
    position smallint NOT NULL CHECK (position >= 1),
    -- As printed, such as '7' or 'A1'.
    number text NOT NULL CHECK (number <> ''),
    title_id bigint NOT NULL UNIQUE REFERENCES texts,
    -- NULL means the Release's Artist credit.
    artist_credit_id bigint UNIQUE REFERENCES artist_credits,
    -- In milliseconds; NULL when unknown.
    length_ms integer CHECK (length_ms >= 0),
    CONSTRAINT tracks_position UNIQUE (medium_id, position) DEFERRABLE INITIALLY DEFERRED
);
CREATE TRIGGER tracks_delete_texts
    AFTER DELETE OR UPDATE OF title_id ON tracks
    FOR EACH ROW EXECUTE FUNCTION delete_owned_texts('title_id');
CREATE TRIGGER tracks_delete_artist_credits
    AFTER DELETE OR UPDATE OF artist_credit_id ON tracks
    FOR EACH ROW EXECUTE FUNCTION delete_owned_artist_credits('artist_credit_id');
