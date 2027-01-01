-- The files a fetch may have left a part of beside their destination
-- (`.dsc-transfer-<transfer_file_id>.part`), from when a job is given one
-- until it is in place (#1284). Without a reference to the Transfer's file,
-- whose row can be gone by the time this is cleared.
CREATE TABLE transfer_parts (
    transfer_file_id bigint PRIMARY KEY,
    media_library_id bigint NOT NULL REFERENCES media_libraries ON DELETE CASCADE,
    -- Where the file goes, relative to the library's root: its part is in
    -- the same folder.
    to_path text NOT NULL,
    -- How often the Agent couldn't remove it.
    failures integer NOT NULL DEFAULT 0
);
CREATE INDEX transfer_parts_media_library_id ON transfer_parts (media_library_id);

-- What was fetched before this and didn't get there, as far as the jobs say.
-- One that left nothing is found to have.
INSERT INTO transfer_parts (transfer_file_id, media_library_id, to_path)
SELECT DISTINCT ON (o.operation ->> 'transfer_file')
       (o.operation ->> 'transfer_file')::bigint, l.id,
       substr(o.operation ->> 'to', length(rtrim(l.root_path, '/')) + 2)
FROM transfer_jobs tj
JOIN jobs j ON j.id = tj.job_id
JOIN media_libraries l ON l.id = j.media_library_id AND l.root_path = j.root_path
CROSS JOIN LATERAL jsonb_array_elements(j.operations) WITH ORDINALITY o (operation, position)
WHERE j.started_at IS NOT NULL
  AND o.operation ->> 'op' = 'download'
  AND NOT EXISTS (SELECT 1 FROM job_results r
                  WHERE r.job_id = j.id AND r.operation = o.position - 1
                    AND r.outcome ->> 'status' = 'done')
  AND NOT EXISTS (SELECT 1 FROM transfer_files f
                  WHERE f.id = (o.operation ->> 'transfer_file')::bigint
                    AND f.state = 'placed')
ORDER BY o.operation ->> 'transfer_file';
