-- A Disc's Pressing details (#865, ADR 0020): what its own surface says
-- about its pressing, read off it by the User and never pulled: its
-- matrix/runout (several lines allowed) and its mastering and mould SID
-- codes. Shown beside the linked Discogs release's identifiers, to tell
-- whether the Copy is that pressing.

ALTER TABLE discs
    ADD COLUMN matrix text CHECK (matrix <> ''),
    ADD COLUMN mastering_sid text CHECK (mastering_sid <> ''),
    ADD COLUMN mould_sid text CHECK (mould_sid <> '');

-- What a Copy is, for its history (ADR 0012): a Disc's Pressing details as
-- a part of their own, `pressing:<medium_id>`, while it has any.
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
               'discogs_folder_id', c.discogs_folder_id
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
