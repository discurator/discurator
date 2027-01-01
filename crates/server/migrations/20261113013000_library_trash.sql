-- A Media library's trash: what the server knows is in it, so its size can
-- be shown and its folders emptied (`media_libraries::trash`), and the
-- setting for emptying it by age.

-- Emptying a library's trash: removing its folders (`remove`). Not used in
-- this migration: a value added to an enum can't be used in the
-- transaction that adds it.
ALTER TYPE job_kind ADD VALUE 'empty_trash';

-- Trash folders older than this many days are removed by themselves; NULL
-- for never (only on request).
ALTER TABLE media_libraries
    ADD COLUMN trash_retention_days integer CHECK (trash_retention_days BETWEEN 1 AND 3650);

-- Every file a job moved into a library's trash, until a job removes it.
-- Files put there otherwise (by hand, or by a job whose outcome never
-- reached the server) aren't known, and are removed with their trash
-- folder all the same.
CREATE TABLE trashed_files (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    -- CASCADE: deleting a library forgets it, and leaves its files.
    media_library_id bigint NOT NULL REFERENCES media_libraries ON DELETE CASCADE,
    -- Relative to the library's root: `.discurator-trash/<batch>/<path>`.
    path text NOT NULL CHECK (path LIKE '.discurator-trash/%/%'),
    -- The trash folder it is in, `.discurator-trash/<batch>`: one per job,
    -- named by when the job was planned.
    folder text NOT NULL CHECK (folder LIKE '.discurator-trash/%' AND path LIKE folder || '/%'),
    size bigint NOT NULL CHECK (size >= 0),
    -- The job that trashed it. SET NULL: the record outlives the job's.
    job_id bigint REFERENCES jobs ON DELETE SET NULL,
    trashed_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT trashed_files_path UNIQUE (media_library_id, path)
);
CREATE INDEX trashed_files_folder ON trashed_files (media_library_id, folder);

-- What jobs trashed before this table existed.
INSERT INTO trashed_files (media_library_id, path, folder, size, job_id, trashed_at)
SELECT j.media_library_id, t.path, substring(t.path FROM '^\.discurator-trash/[^/]+'),
       (r.outcome -> 'file' ->> 'size')::bigint, j.id, r.finished_at
FROM jobs j
JOIN job_results r ON r.job_id = j.id
CROSS JOIN LATERAL (
    SELECT substr(j.operations -> r.operation ->> 'to', length(rtrim(j.root_path, '/')) + 2)
        AS path
) t
WHERE j.media_library_id IS NOT NULL AND j.root_path IS NOT NULL
  AND j.operations -> r.operation ->> 'op' = 'trash'
  AND r.outcome ->> 'status' = 'done'
  AND r.outcome -> 'file' ->> 'size' IS NOT NULL
  AND starts_with(j.operations -> r.operation ->> 'to', rtrim(j.root_path, '/') || '/.discurator-trash/')
  AND t.path ~ '^\.discurator-trash/[^/]+/.'
ON CONFLICT DO NOTHING;
