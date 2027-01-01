-- Displayable text fields (Artist names; Release, Medium and Track titles; …).
-- Each field is one row in texts holding its Original, plus a row in
-- text_variants for each Variant. The entity owning the field references it
-- (`title_id bigint NOT NULL UNIQUE REFERENCES texts`) and attaches the
-- delete_owned_texts trigger below, so the text goes when its owner does.
-- One table for every entity's fields means one place to search (pg_trgm over
-- texts.original and text_variants.value) and one implementation of storage.

CREATE TABLE texts (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    -- As printed, in its own script. The server stores it NFC-normalised and
    -- trimmed.
    original text NOT NULL CHECK (original <> '')
);

CREATE TABLE text_variants (
    text_id bigint NOT NULL REFERENCES texts (id) ON DELETE CASCADE,
    -- A canonical BCP 47 tag (language, then optional script, region and
    -- variants), checked against the IANA registry by the server. The pattern
    -- only catches what is plainly not one. "C" collation so tags sort the
    -- way the server sorts them.
    tag text COLLATE "C" NOT NULL CHECK (
        tag ~ '^[a-z]{2,3}(-[A-Z][a-z]{3})?(-([A-Z]{2}|[0-9]{3}))?(-([a-z0-9]{5,8}|[0-9][a-z0-9]{3}))*$'
    ),
    value text NOT NULL CHECK (value <> ''),
    -- At most one Variant per tag per field.
    PRIMARY KEY (text_id, tag)
);

-- Deletes the texts a row referenced once the row is deleted, or once an
-- update points it at different texts. Attach it to every table that owns
-- text fields, naming the columns:
--
--   CREATE TRIGGER artists_delete_texts
--       AFTER DELETE OR UPDATE OF name_id ON artists
--       FOR EACH ROW EXECUTE FUNCTION delete_owned_texts('name_id');
--
-- Row triggers fire for cascaded deletes too, so deleting a Release takes the
-- titles of its Media and Tracks with it.
CREATE FUNCTION delete_owned_texts() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    old_row jsonb := to_jsonb(OLD);
    new_row jsonb := CASE WHEN TG_OP = 'UPDATE' THEN to_jsonb(NEW) END;
    column_name text;
BEGIN
    FOREACH column_name IN ARRAY TG_ARGV LOOP
        IF NOT old_row ? column_name THEN
            RAISE EXCEPTION 'delete_owned_texts: % has no column %', TG_TABLE_NAME, column_name;
        END IF;
        IF TG_OP = 'UPDATE' AND new_row -> column_name = old_row -> column_name THEN
            CONTINUE;
        END IF;
        DELETE FROM texts WHERE id = (old_row ->> column_name)::bigint;
    END LOOP;
    RETURN NULL;
END
$$;
