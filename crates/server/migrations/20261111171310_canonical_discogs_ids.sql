-- A Discogs snapshot's external ID is the release number's canonical text
-- (`7789130`), which `POST /api/releases/import` didn't keep: it stored
-- the number as given, so `007789130` or `+7789130` started a second
-- history beside the canonical one. Rename those, so each continues the
-- canonical history. The import only kept numbers that parsed as positive
-- `i64`s, so each fits a bigint.
UPDATE source_snapshots
SET external_id = external_id::bigint::text
WHERE source = 'discogs'
    AND external_id ~ '^\+?[0-9]+$'
    AND external_id !~ '^[1-9][0-9]*$';
