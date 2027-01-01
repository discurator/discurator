-- An Artist's details and Snapshots (#867, ADR 0020).
--
-- Details, which only MusicBrainz has: what kind of artist it is, its area
-- (a city or a country, as MusicBrainz names it), its country (ISO 3166-1),
-- when it began and ended (`YYYY[-MM[-DD]]`), and its disambiguation. All
-- optional, and empty until edited or pulled (#868): there are no Artist
-- Snapshots to fill them from.
CREATE TYPE artist_type AS ENUM ('person', 'group', 'orchestra', 'choir', 'character', 'other');

ALTER TABLE artists
    ADD COLUMN artist_type artist_type,
    ADD COLUMN area text CHECK (area <> ''),
    ADD COLUMN country text CHECK (country ~ '^[A-Z]{2}$'),
    ADD COLUMN begin_date text CHECK (begin_date ~ '^[0-9]{4}(-[0-9]{2}(-[0-9]{2})?)?$'),
    ADD COLUMN end_date text CHECK (end_date ~ '^[0-9]{4}(-[0-9]{2}(-[0-9]{2})?)?$'),
    ADD COLUMN disambiguation text CHECK (disambiguation <> '');

-- What a source said about an Artist, as fetched, as `source_snapshots`
-- keeps a Release's: a new row only when the document changed, otherwise
-- the newest is checked again.
CREATE TABLE artist_snapshots (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    artist_id bigint NOT NULL REFERENCES artists ON DELETE CASCADE,
    source metadata_source NOT NULL,
    -- A MusicBrainz artist ID, or a Discogs artist number.
    external_id text NOT NULL CHECK (external_id <> ''),
    payload jsonb NOT NULL,
    fetched_at timestamptz NOT NULL DEFAULT now(),
    checked_at timestamptz NOT NULL DEFAULT now(),
    -- What an Artist's pulls (#868) reference.
    CONSTRAINT artist_snapshots_artist UNIQUE (id, artist_id)
);
CREATE INDEX artist_snapshots_versions
    ON artist_snapshots (artist_id, source, external_id, fetched_at DESC, id DESC);

-- What an Artist is, for its history (ADR 0012), with its details.
CREATE OR REPLACE FUNCTION history_artists(ids bigint[])
RETURNS TABLE (id bigint, revision bigint, label text, collection_ids bigint[], fields jsonb)
LANGUAGE sql STABLE AS $$
    SELECT a.id, a.revision, t.original, '{}'::bigint[],
           jsonb_build_object(
               'name', history_text(a.name_id),
               'sort_name', a.sort_name,
               'musicbrainz_id', a.musicbrainz_id,
               'discogs_id', a.discogs_id,
               'artist_type', a.artist_type,
               'area', a.area,
               'country', a.country,
               'begin_date', a.begin_date,
               'end_date', a.end_date,
               'disambiguation', a.disambiguation
           )
    FROM artists a JOIN texts t ON t.id = a.name_id
    WHERE a.id = ANY (ids)
$$;
