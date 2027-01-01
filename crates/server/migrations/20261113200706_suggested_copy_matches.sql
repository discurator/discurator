-- Suggested Copies that are Copies already (#371): an item of a Discogs
-- collection the Collection has a Copy of that isn't linked to any item
-- (a Copy migrated from 0.11 without its instance id, say). The import
-- matches them when it reads (`discogs/matching.rs`); what is kept here is
-- what that needs and the User's choice.

-- The barcodes of the item's Discogs release, as fetched: every `Barcode`
-- identifier's value, as Discogs gives it.
ALTER TABLE suggested_copies ADD COLUMN barcodes text[] NOT NULL DEFAULT '{}';

UPDATE suggested_copies
SET barcodes = ARRAY(
    SELECT trim(identifier->>'value')
    FROM jsonb_array_elements(
        CASE WHEN jsonb_typeof(release_document->'identifiers') = 'array'
             THEN release_document->'identifiers' ELSE '[]' END) AS identifier
    WHERE identifier->>'type' = 'Barcode' AND trim(coalesce(identifier->>'value', '')) <> '')
WHERE release_document IS NOT NULL;

-- The User's choice: the Copy accepting it links (`copy_id`), or a new Copy
-- whatever matches (`new_copy`). Neither is the match the import makes.
ALTER TABLE suggested_copies
    ADD COLUMN copy_id bigint REFERENCES copies ON DELETE SET NULL,
    ADD COLUMN new_copy boolean NOT NULL DEFAULT false,
    ADD CONSTRAINT suggested_copies_one_choice CHECK (NOT (new_copy AND copy_id IS NOT NULL));

-- A Copy is one item: two suggestions can't both be picked for it.
CREATE UNIQUE INDEX suggested_copies_copy ON suggested_copies (copy_id);

-- Whether an accepted one linked a Copy that was there, rather than made one.
ALTER TABLE suggested_copy_accept_items ADD COLUMN copy_linked boolean NOT NULL DEFAULT false;
