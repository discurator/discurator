-- Artists, and the Artist credits that Releases and Tracks are credited to.

-- A performer or group. Its name is a Text (an Original plus Variants); its
-- sort name is one plain string, because it only decides the order of lists
-- and one order must hold for everyone.
CREATE TABLE artists (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name_id bigint NOT NULL UNIQUE REFERENCES texts,
    -- Such as "Beatles, The" or "Utada, Hikaru". The server stores it
    -- NFC-normalised and trimmed.
    sort_name text NOT NULL CHECK (sort_name <> ''),
    musicbrainz_id uuid,
    discogs_id bigint CHECK (discogs_id > 0),
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE TRIGGER artists_delete_texts
    AFTER DELETE OR UPDATE OF name_id ON artists
    FOR EACH ROW EXECUTE FUNCTION delete_owned_texts('name_id');
-- One Artist per MusicBrainz or Discogs artist. NULLs don't clash.
CREATE UNIQUE INDEX artists_musicbrainz_id ON artists (musicbrainz_id);
CREATE UNIQUE INDEX artists_discogs_id ON artists (discogs_id);
-- The list's order, and paging through it.
CREATE INDEX artists_sort_order ON artists (lower(sort_name), id);

-- Searching by any name form: case-insensitive substring and word
-- similarity over the sort name, and over every Text's Original and
-- Variants. The text indexes serve every entity with text fields, not only
-- Artists.
CREATE INDEX artists_sort_name_trgm ON artists USING gin (sort_name gin_trgm_ops);
CREATE INDEX texts_original_trgm ON texts USING gin (original gin_trgm_ops);
CREATE INDEX text_variants_value_trgm ON text_variants USING gin (value gin_trgm_ops);

-- The ordered Artists a Release or Track is credited to. A credit has one
-- owner, which references it (`artist_credit_id bigint NOT NULL UNIQUE
-- REFERENCES artist_credits`) and attaches the delete_owned_artist_credits
-- trigger below, so the credit goes when its owner does.
CREATE TABLE artist_credits (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY
);

-- One Artist in a credit. The credit reads as each entry's name followed by
-- its joining phrase, in position order.
CREATE TABLE artist_credit_entries (
    credit_id bigint NOT NULL REFERENCES artist_credits ON DELETE CASCADE,
    -- 0, 1, 2, … within the credit.
    position smallint NOT NULL CHECK (position >= 0),
    -- An Artist can't be deleted while it is credited.
    artist_id bigint NOT NULL REFERENCES artists ON DELETE RESTRICT,
    -- The name as printed on this credit, when it differs from the Artist's
    -- own; NULL means the Artist's name.
    credited_name_id bigint UNIQUE REFERENCES texts,
    -- What follows the name, such as ' feat. ' or ' & '; spaces included.
    join_phrase text NOT NULL DEFAULT '',
    PRIMARY KEY (credit_id, position)
);
CREATE INDEX artist_credit_entries_artist_id ON artist_credit_entries (artist_id);
CREATE TRIGGER artist_credit_entries_delete_texts
    AFTER DELETE OR UPDATE OF credited_name_id ON artist_credit_entries
    FOR EACH ROW EXECUTE FUNCTION delete_owned_texts('credited_name_id');

-- Deletes the Artist credits a row referenced once the row is deleted, or
-- once an update points it at a different credit, like delete_owned_texts:
--
--   CREATE TRIGGER releases_delete_artist_credits
--       AFTER DELETE OR UPDATE OF artist_credit_id ON releases
--       FOR EACH ROW EXECUTE FUNCTION delete_owned_artist_credits('artist_credit_id');
CREATE FUNCTION delete_owned_artist_credits() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    old_row jsonb := to_jsonb(OLD);
    new_row jsonb := CASE WHEN TG_OP = 'UPDATE' THEN to_jsonb(NEW) END;
    column_name text;
BEGIN
    FOREACH column_name IN ARRAY TG_ARGV LOOP
        IF NOT old_row ? column_name THEN
            RAISE EXCEPTION 'delete_owned_artist_credits: % has no column %', TG_TABLE_NAME, column_name;
        END IF;
        IF TG_OP = 'UPDATE' AND new_row -> column_name = old_row -> column_name THEN
            CONTINUE;
        END IF;
        DELETE FROM artist_credits WHERE id = (old_row ->> column_name)::bigint;
    END LOOP;
    RETURN NULL;
END
$$;
