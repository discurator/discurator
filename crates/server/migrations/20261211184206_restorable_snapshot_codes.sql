-- A restored backup has its Snapshots (#1089). `snapshot_catalogue_codes`
-- called `snapshot_label_pairs` and `search_code` by name, looked up through
-- the `search_path` whenever it ran. `pg_restore` runs with an empty one, so
-- it couldn't create `source_snapshots`, whose generated column
-- `catalogue_codes` calls the function.
--
-- With an SQL-standard body, as `search_fold` and `search_code` have, the
-- calls are resolved once, here, and `pg_dump` writes them with their schema.
-- The function gives what it gave before, so the stored column and its index
-- stay as they are: nothing is rewritten.
CREATE OR REPLACE FUNCTION snapshot_catalogue_codes(source metadata_source, payload jsonb)
RETURNS text[]
LANGUAGE sql IMMUTABLE PARALLEL SAFE
BEGIN ATOMIC
    SELECT coalesce(array_agg(DISTINCT codes.code ORDER BY codes.code), '{}')
    FROM (SELECT search_code(p.catalogue_number) AS code
          FROM snapshot_label_pairs(source, payload) AS p) AS codes
    WHERE codes.code <> '';
END;
