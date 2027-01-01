-- A Copy's Missing parts (#864, ADR 0020): which of the things its Release
-- comes with (an obi, a slipcase; #859) this Copy hasn't got. Empty by
-- default: a Copy has everything its Release comes with until someone says
-- otherwise. A Digital Copy has none, as it has no sleeve.

ALTER TABLE copies
    ADD COLUMN missing_parts release_part[] NOT NULL DEFAULT '{}'
        CHECK (array_position(missing_parts, NULL) IS NULL),
    DROP CONSTRAINT copies_digital_has_no_sleeve,
    ADD CONSTRAINT copies_digital_has_no_sleeve CHECK (
        kind = 'physical'
        OR (sleeve_condition IS NULL AND sleeve_type IS NULL AND discogs_folder_id IS NULL
            AND missing_parts = '{}')
    );

-- What a Copy is, for its history (ADR 0012), with its Missing parts.
CREATE OR REPLACE FUNCTION history_copies(ids bigint[])
RETURNS TABLE (id bigint, revision bigint, label text, collection_ids bigint[], fields jsonb)
LANGUAGE sql STABLE AS $$
    SELECT c.id, c.revision, t.original, ARRAY[c.collection_id],
           jsonb_build_object(
               'kind', c.kind,
               'collection_id', c.collection_id,
               'release_id', c.release_id,
               'location_id', c.location_id,
               'sleeve_condition', c.sleeve_condition,
               'sleeve_type', c.sleeve_type,
               'notes', c.notes,
               'discogs_folder_id', c.discogs_folder_id,
               'missing_parts', to_jsonb(c.missing_parts)
           )
           || coalesce(
               (SELECT jsonb_object_agg(
                           'disc:' || d.medium_id,
                           CASE WHEN d.missing THEN 'missing' ELSE d.media_condition::text END)
                FROM discs d
                WHERE d.copy_id = c.id AND (d.media_condition IS NOT NULL OR d.missing)),
               '{}'::jsonb
           )
           || coalesce(
               (SELECT jsonb_object_agg(
                           'pressing:' || d.medium_id,
                           jsonb_build_object(
                               'matrix', d.matrix,
                               'mastering_sid', d.mastering_sid,
                               'mould_sid', d.mould_sid))
                FROM discs d
                WHERE d.copy_id = c.id
                  AND (d.matrix IS NOT NULL OR d.mastering_sid IS NOT NULL
                       OR d.mould_sid IS NOT NULL)),
               '{}'::jsonb
           )
           || coalesce(
               (SELECT jsonb_object_agg('photo:' || i.id, jsonb_build_object('caption', i.caption))
                FROM copy_images i WHERE i.copy_id = c.id),
               '{}'::jsonb
           )
    FROM copies c
    JOIN releases r ON r.id = c.release_id
    JOIN texts t ON t.id = r.title_id
    WHERE c.id = ANY (ids)
$$;
