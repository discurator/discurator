-- Scheduled Scans and verifies, per Media library (#504,
-- `media_libraries::schedule`).

-- Each schedule as its `PUT` takes it (`ScanSchedule`, `VerifySchedule`:
-- `every`, `weekday`, `day`, `hour`, and a Scan's `collection_id`), checked
-- by the server; NULL for none. Who set it, and when: a schedule is due
-- only at times after it was set, and its runs are made by that User.
ALTER TABLE media_libraries
    ADD COLUMN scan_schedule jsonb,
    ADD COLUMN scan_schedule_set_by bigint REFERENCES users ON DELETE SET NULL,
    ADD COLUMN scan_schedule_set_at timestamptz,
    ADD COLUMN verify_schedule jsonb,
    ADD COLUMN verify_schedule_set_by bigint REFERENCES users ON DELETE SET NULL,
    ADD COLUMN verify_schedule_set_at timestamptz,
    ADD CONSTRAINT media_libraries_scan_schedule_set CHECK (
        (scan_schedule IS NULL) = (scan_schedule_set_at IS NULL)
    ),
    ADD CONSTRAINT media_libraries_verify_schedule_set CHECK (
        (verify_schedule IS NULL) = (verify_schedule_set_at IS NULL)
    );

-- The time a scheduled run was for; NULL for one started by hand. What is
-- due is worked out from the latest of these, so a restart neither misses a
-- run nor makes one twice.
ALTER TABLE scans ADD COLUMN scheduled_for timestamptz;
CREATE INDEX scans_scheduled ON scans (media_library_id, scheduled_for)
    WHERE scheduled_for IS NOT NULL;

ALTER TABLE bulk_jobs
    ADD COLUMN scheduled_for timestamptz,
    -- When Admins were told what a scheduled verify found, once.
    ADD COLUMN notified_at timestamptz;
CREATE INDEX bulk_jobs_scheduled ON bulk_jobs (media_library_id, scheduled_for)
    WHERE scheduled_for IS NOT NULL;

-- A job a schedule made: a scheduled Scan's, or one of a scheduled verify's.
ALTER TABLE jobs ADD COLUMN scheduled boolean NOT NULL DEFAULT false;

-- The schedules are fields of a Media library's history (ADR 0012).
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
               'verify_schedule', m.verify_schedule
           )
    FROM media_libraries m
    WHERE m.id = ANY (ids)
$$;
