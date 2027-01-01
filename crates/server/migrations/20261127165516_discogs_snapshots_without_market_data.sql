-- Discogs' market data out of the release documents already kept (#856).
--
-- A Discogs release document carries the marketplace's and the community's
-- counts (`num_for_sale`, `lowest_price`, `community.have`, `community.want`,
-- `community.rating`), which change on nearly every fetch, so each re-fetch
-- stored a new Snapshot and showed "Changed upstream" for nothing. The
-- client now drops them from every document it fetches
-- (`discogs::client::without_market_data`); this drops them from the
-- documents kept before, so the next fetch compares like with like. No field
-- of any Release changes, and no Snapshot is deleted: two versions that
-- differed only in these counts stay two versions.
--
-- Only the documents that have one of the keys are rewritten.

CREATE FUNCTION pg_temp.without_market_data(document jsonb) RETURNS jsonb
LANGUAGE sql IMMUTABLE AS $$
    SELECT CASE
        WHEN jsonb_typeof(document->'community') = 'object'
            THEN (document - 'num_for_sale' - 'lowest_price')
                || jsonb_build_object('community',
                    (document->'community') - 'have' - 'want' - 'rating')
        ELSE document - 'num_for_sale' - 'lowest_price'
    END
$$;

UPDATE source_snapshots
SET payload = pg_temp.without_market_data(payload)
WHERE source = 'discogs'
    AND jsonb_typeof(payload) = 'object'
    AND (payload ?| ARRAY['num_for_sale', 'lowest_price']
        OR (jsonb_typeof(payload->'community') = 'object'
            AND payload->'community' ?| ARRAY['have', 'want', 'rating']));

-- A suggested Copy's release, fetched by the Discogs import, becomes the
-- Release's first Snapshot when it is accepted.
UPDATE suggested_copies
SET release_document = pg_temp.without_market_data(release_document)
WHERE jsonb_typeof(release_document) = 'object'
    AND (release_document ?| ARRAY['num_for_sale', 'lowest_price']
        OR (jsonb_typeof(release_document->'community') = 'object'
            AND release_document->'community' ?| ARRAY['have', 'want', 'rating']));
