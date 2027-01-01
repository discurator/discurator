-- The Copies and Releases filter also finds Labels, Genres and a Copy's
-- notes (#1231): their folded forms, stored and indexed as the titles' are
-- (the `listing_search` migration says why). A Collection's and a
-- Location's names are few, so they are folded when they are asked for.

-- Several values folded into one, a line each, so that one trigram index
-- finds any of them. `array_to_string` is only STABLE because it takes any
-- type; for text it depends on nothing, so this is IMMUTABLE in fact.
CREATE FUNCTION search_fold_lines(text[]) RETURNS text
    LANGUAGE sql IMMUTABLE PARALLEL SAFE STRICT
    RETURN search_fold(array_to_string($1, E'\n'));

ALTER TABLE release_labels ADD COLUMN label_folded text
    GENERATED ALWAYS AS (search_fold(label)) STORED;
ALTER TABLE releases ADD COLUMN genres_folded text
    GENERATED ALWAYS AS (search_fold_lines(genres)) STORED;
ALTER TABLE copies ADD COLUMN notes_folded text
    GENERATED ALWAYS AS (search_fold(notes)) STORED;

CREATE INDEX release_labels_label_folded_trgm ON release_labels
    USING gin (label_folded gin_trgm_ops);
CREATE INDEX releases_genres_folded_trgm ON releases USING gin (genres_folded gin_trgm_ops);
CREATE INDEX copies_notes_folded_trgm ON copies USING gin (notes_folded gin_trgm_ops);
