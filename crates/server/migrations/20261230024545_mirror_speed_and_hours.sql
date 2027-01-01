-- How fast a Mirror on another Agent may copy, and when (#1175).

ALTER TABLE following_libraries
    -- In Mbit/s, on each of the two legs; null for no limit.
    ADD COLUMN max_mbit_per_second integer CHECK (max_mbit_per_second BETWEEN 2 AND 10000),
    -- The hours it may copy in, of the server's time zone: from the first
    -- until the second, across midnight when that is the smaller one. Null
    -- for any time.
    ADD COLUMN copy_from smallint CHECK (copy_from BETWEEN 0 AND 23),
    ADD COLUMN copy_to smallint CHECK (copy_to BETWEEN 0 AND 23),
    ADD CONSTRAINT following_libraries_copying_hours
        CHECK ((copy_from IS NULL) = (copy_to IS NULL) AND copy_from <> copy_to),
    -- What was copied lately and how long that took, what is older counting
    -- for less and less: their quotient is the speed seen.
    ADD COLUMN copied_bytes double precision NOT NULL DEFAULT 0,
    ADD COLUMN copied_seconds double precision NOT NULL DEFAULT 0;

-- A Transfer to a following library that waits for its hours: it is neither
-- sent nor fetched meanwhile, and carries on from where it is.
ALTER TABLE transfers
    ADD COLUMN held boolean NOT NULL DEFAULT false CHECK (NOT held OR kind = 'follow');

-- Both are settings of the library, so they join what it follows in the edit
-- history (ADR 0012).
CREATE OR REPLACE FUNCTION history_media_libraries(ids bigint[])
RETURNS TABLE (id bigint, revision bigint, label text, collection_ids bigint[], fields jsonb)
LANGUAGE sql STABLE AS $$
    SELECT m.id, m.revision, m.name, '{}'::bigint[],
           jsonb_build_object(
               'name', m.name,
               'agent_id', m.agent_id,
               'root_path', m.root_path,
               'folder_pattern', m.folder_pattern,
               'medium_pattern', m.medium_pattern,
               'track_pattern', m.track_pattern,
               'path_variants', to_jsonb(m.path_variants),
               'tag_variants', to_jsonb(m.tag_variants),
               'embed_front_cover', m.embed_front_cover,
               'write_cover_sidecar', m.write_cover_sidecar,
               'trash_retention_days', m.trash_retention_days,
               'excluded_paths', to_jsonb(m.excluded_paths),
               'scan_schedule', m.scan_schedule,
               'verify_schedule', m.verify_schedule,
               'follows', (SELECT jsonb_build_object(
                                      'kind', f.kind,
                                      'source_media_library_id', f.source_media_library_id,
                                      'max_mbit_per_second', f.max_mbit_per_second,
                                      'copying_hours',
                                      CASE WHEN f.copy_from IS NOT NULL THEN
                                          jsonb_build_object('from', f.copy_from, 'to', f.copy_to)
                                      END)
                           FROM following_libraries f WHERE f.media_library_id = m.id)
           )
    FROM media_libraries m
    WHERE m.id = ANY (ids)
$$;
