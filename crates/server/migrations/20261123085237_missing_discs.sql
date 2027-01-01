-- A Disc of a physical Copy can be missing (#506): a CD+DVD Copy whose
-- bonus DVD is lost, a box set short a disc. It stays a Disc of the Copy,
-- so a physical Copy still has one per Medium, but it has no condition, and
-- the Copy's media condition and rip state are the other Discs'.
ALTER TABLE discs
    ADD COLUMN missing boolean NOT NULL DEFAULT false,
    ADD CONSTRAINT discs_missing_not_graded CHECK (NOT missing OR media_condition IS NULL);

-- A Copy, for its history (ADR 0012): a Disc's field is its grade, or
-- "missing", and a Disc that is neither isn't a field, as before.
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
               (SELECT jsonb_object_agg('photo:' || i.id, jsonb_build_object('caption', i.caption))
                FROM copy_images i WHERE i.copy_id = c.id),
               '{}'::jsonb
           )
    FROM copies c
    JOIN releases r ON r.id = c.release_id
    JOIN texts t ON t.id = r.title_id
    WHERE c.id = ANY (ids)
$$;
