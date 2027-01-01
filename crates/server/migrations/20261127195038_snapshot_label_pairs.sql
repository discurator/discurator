-- Matching on every catalogue number, the Release's and its Snapshots'
-- (#863, ADR 0020). A Release's own side of matching is every one of its
-- Labels, plus the label and catalogue number pairs in the newest Snapshot
-- of each release it is linked to, pulled or not: matching gets better at
-- once, with nothing edited and nothing pulled.

-- The label and catalogue number pairs a source's release document has, as
-- the Pull maps them (`musicbrainz::mapping`, `discogs::mapping`):
-- MusicBrainz's `label-info` and Discogs' `labels` (without the ` (2)` it
-- adds to a name another label has). `[no label]`, `Not On Label`, `[none]`
-- and `none` are empty sides. Anything else (a master, a pseudo-release
-- without labels) has none.
CREATE FUNCTION snapshot_label_pairs(source metadata_source, payload jsonb)
RETURNS TABLE (label text, catalogue_number text)
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
    SELECT pairs.label, pairs.catalogue_number FROM (
    SELECT CASE WHEN v.label = '' OR v.label = '[no label]' OR v.label LIKE 'Not On Label%'
                THEN NULL ELSE v.label END AS label,
           CASE WHEN v.number = '' OR lower(v.number) IN ('[none]', 'none')
                THEN NULL ELSE v.number END AS catalogue_number
    FROM jsonb_array_elements(CASE
             WHEN source = 'musicbrainz' AND jsonb_typeof(payload->'label-info') = 'array'
                 THEN payload->'label-info'
             WHEN source = 'discogs' AND jsonb_typeof(payload->'labels') = 'array'
                 THEN payload->'labels'
             ELSE '[]'::jsonb
         END) AS e,
         LATERAL (SELECT
             btrim(CASE WHEN source = 'musicbrainz'
                        THEN CASE WHEN jsonb_typeof(e->'label') = 'object'
                                  THEN e->'label'->>'name' END
                        ELSE regexp_replace(e->>'name', '\s*\(\d+\)$', '') END) AS label,
             btrim(CASE WHEN source = 'musicbrainz' THEN e->>'catalog-number'
                        ELSE e->>'catno' END) AS number
         ) AS v
    WHERE jsonb_typeof(e) = 'object'
    ) AS pairs
    -- A pair with neither side isn't one.
    WHERE pairs.label IS NOT NULL OR pairs.catalogue_number IS NOT NULL
$$;

-- Their catalogue numbers as matching compares them (`search_code`), each
-- once.
CREATE FUNCTION snapshot_catalogue_codes(source metadata_source, payload jsonb)
RETURNS text[]
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
    SELECT coalesce(array_agg(DISTINCT code ORDER BY code), '{}')
    FROM (SELECT search_code(p.catalogue_number) AS code
          FROM snapshot_label_pairs(source, payload) AS p) AS codes
    WHERE code <> ''
$$;

-- Stored and indexed, so a lookup by catalogue number (Scan matching's,
-- disc suggestions') finds the Releases whose Snapshots have it without
-- reading every document.
ALTER TABLE source_snapshots ADD COLUMN catalogue_codes text[]
    GENERATED ALWAYS AS (snapshot_catalogue_codes(source, payload)) STORED;
CREATE INDEX source_snapshots_catalogue_codes ON source_snapshots USING gin (catalogue_codes);

-- Whether `snapshot` is the newest of a release the Release `release_id`
-- is linked to: the one whose pairs count as the Release's.
CREATE FUNCTION snapshot_is_linked_newest(
    release_id bigint, source metadata_source, external_id text, id bigint
) RETURNS boolean
LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT EXISTS (
        SELECT 1 FROM releases r
        WHERE r.id = release_id
          AND external_id = CASE source WHEN 'musicbrainz' THEN r.musicbrainz_id::text
                                        ELSE r.discogs_id::text END)
       AND id = (SELECT s.id FROM source_snapshots s
                 WHERE s.release_id = snapshot_is_linked_newest.release_id
                   AND s.source = snapshot_is_linked_newest.source
                   AND s.external_id = snapshot_is_linked_newest.external_id
                 ORDER BY s.fetched_at DESC, s.id DESC
                 LIMIT 1)
$$;

-- The Release's side of matching: every Label's pair, then its linked
-- Snapshots', folded (`search_code`, an empty side ''), each pair once.
CREATE FUNCTION release_label_codes(release_id bigint)
RETURNS TABLE (label text, catalogue_number text)
LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT DISTINCT coalesce(search_code(pairs.label), ''),
                    coalesce(search_code(pairs.catalogue_number), '')
    FROM (
        SELECT l.label, l.catalogue_number
        FROM release_labels l WHERE l.release_id = release_label_codes.release_id
        UNION ALL
        SELECT p.label, p.catalogue_number
        FROM source_snapshots s, snapshot_label_pairs(s.source, s.payload) AS p
        WHERE s.release_id = release_label_codes.release_id
          AND snapshot_is_linked_newest(s.release_id, s.source, s.external_id, s.id)
    ) AS pairs
$$;

-- The Releases that have the catalogue number `code` (folded): on one of
-- their Labels, or in a linked Snapshot.
CREATE FUNCTION releases_with_catalogue_code(code text)
RETURNS SETOF bigint
LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT l.release_id FROM release_labels l WHERE l.catalogue_number_code = code
    UNION
    SELECT s.release_id FROM source_snapshots s
    WHERE s.catalogue_codes @> ARRAY[code]
      AND snapshot_is_linked_newest(s.release_id, s.source, s.external_id, s.id)
$$;
