-- Searching and listing Releases and Copies (#31): case- and
-- accent-insensitive trigram search over every name form, and over
-- catalogue numbers and barcodes.

-- unaccent is a trusted extension, like pg_trgm: the database owner can
-- create it without being a superuser.
CREATE EXTENSION IF NOT EXISTS unaccent;

-- What search compares: lower case, without accents ('Fantôme' and
-- 'FANTOME' are both 'fantome'), full-width Latin as ASCII. unaccent() is
-- only STABLE, because it reads its dictionary by name through the
-- search_path; naming the dictionary by OID (the cast below is resolved
-- when the function is created, as is the whole SQL-standard body) makes
-- this IMMUTABLE in fact, so generated columns and indexes can use it.
CREATE FUNCTION search_fold(text) RETURNS text
    LANGUAGE sql IMMUTABLE PARALLEL SAFE STRICT
    RETURN lower(unaccent('unaccent'::regdictionary, $1));

-- A catalogue number or barcode as search compares it: folded, and with
-- everything but letters and digits removed, so 'TOCT-24065',
-- 'toct 24065' and 'TOCT24065' are one.
CREATE FUNCTION search_code(text) RETURNS text
    LANGUAGE sql IMMUTABLE PARALLEL SAFE STRICT
    RETURN regexp_replace(search_fold($1), '[^[:alnum:]]+', '', 'g');

-- The folded forms, stored, with the trigram indexes search uses on them.
-- Stored rather than only indexed as expressions, because a search too
-- short for trigrams (a two-character Japanese title such as 初恋) can't
-- narrow anything with the index and compares every row instead, which is
-- quick against a stored column and slow when each row is unaccented again.
-- They replace the indexes over the forms as stored, which nothing queries
-- any more.
ALTER TABLE texts ADD COLUMN original_folded text
    GENERATED ALWAYS AS (search_fold(original)) STORED;
ALTER TABLE text_variants ADD COLUMN value_folded text
    GENERATED ALWAYS AS (search_fold(value)) STORED;
ALTER TABLE artists ADD COLUMN sort_name_folded text
    GENERATED ALWAYS AS (search_fold(sort_name)) STORED;
ALTER TABLE releases ADD COLUMN catalogue_number_code text
    GENERATED ALWAYS AS (search_code(catalogue_number)) STORED;
ALTER TABLE releases ADD COLUMN barcode_code text
    GENERATED ALWAYS AS (search_code(barcode)) STORED;

CREATE INDEX texts_original_folded_trgm ON texts USING gin (original_folded gin_trgm_ops);
CREATE INDEX text_variants_value_folded_trgm ON text_variants
    USING gin (value_folded gin_trgm_ops);
CREATE INDEX artists_sort_name_folded_trgm ON artists USING gin (sort_name_folded gin_trgm_ops);
CREATE INDEX releases_catalogue_number_code_trgm ON releases
    USING gin (catalogue_number_code gin_trgm_ops);
CREATE INDEX releases_barcode_code_trgm ON releases USING gin (barcode_code gin_trgm_ops);
DROP INDEX texts_original_trgm;
DROP INDEX text_variants_value_trgm;
DROP INDEX artists_sort_name_trgm;

-- Finding the Release a Variant or a credited name belongs to: the
-- text_variants primary key starts with text_id, releases.title_id and
-- artist_credit_entries.credited_name_id are unique, and so indexed; an
-- Artist's credits are found through artist_credit_entries_artist_id.
-- Nothing else is needed at a household's scale: the lists' sorts are on
-- a few thousand rows, which PostgreSQL sorts in memory in a few
-- milliseconds.
