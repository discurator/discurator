-- Jobs remember the root they were planned against, and flag corrupted
-- audio (#127). See "Planner and jobs" in docs/agents/rewrite.md.

-- The library's root when the job was planned: every path in its
-- operations is under it. A job whose library has another root by the time
-- it is executed or handed out is refused, since its paths point at where
-- the library was. Null only for a job planned before this was recorded
-- whose library was deleted before it was.
ALTER TABLE jobs ADD COLUMN root_path text;
UPDATE jobs j SET root_path = l.root_path
FROM media_libraries l WHERE l.id = j.media_library_id;

-- An operation found that writing tags or a cover would have changed the
-- file's audio (its outcome is `corrupted`; the original was kept).
ALTER TABLE jobs ADD COLUMN corrupted boolean NOT NULL DEFAULT false;
UPDATE jobs j SET corrupted = true
WHERE EXISTS (
    SELECT FROM job_results r
    WHERE r.job_id = j.id AND r.outcome->>'status' = 'corrupted'
);
CREATE INDEX jobs_corrupted ON jobs (id) WHERE corrupted;
