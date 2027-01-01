-- What the Mirrors pages show besides (#1215): how a library's last verify
-- went, in files, and since when a following library has been in step.

-- A verify of every Holding with files that the library had when it was made,
-- scheduled or by hand.
ALTER TABLE bulk_jobs ADD COLUMN whole_library boolean NOT NULL DEFAULT false;
UPDATE bulk_jobs b SET whole_library = true
WHERE b.action = 'verify'
  AND (b.scheduled_for IS NOT NULL
       OR NOT EXISTS (SELECT 1 FROM holdings h
                      WHERE h.media_library_id = b.media_library_id
                        AND h.created_at <= b.created_at
                        AND NOT EXISTS (SELECT 1 FROM bulk_job_items i
                                        WHERE i.bulk_job_id = b.id AND i.holding_id = h.id)));
CREATE INDEX bulk_jobs_whole_library ON bulk_jobs (media_library_id, executed_at)
    WHERE whole_library AND executed_at IS NOT NULL;

-- How many files its job writes, measures or checks, without reading the plan.
ALTER TABLE bulk_job_items ADD COLUMN files integer GENERATED ALWAYS AS (
    CASE WHEN jsonb_typeof(plan -> 'files') = 'array' THEN jsonb_array_length(plan -> 'files') END
) STORED;

-- What a verify job found. The files' own rows say what the last verify of
-- each found, so they no longer add up once some are verified again.
ALTER TABLE holding_jobs
    ADD COLUMN verified_files integer CHECK (verified_files >= 0),
    ADD COLUMN intact_files integer CHECK (intact_files >= 0);
-- Those of earlier ones are in their logs.
UPDATE holding_jobs hj SET verified_files = f.found[1]::integer, intact_files = f.found[2]::integer
FROM (SELECT DISTINCT ON (l.job_id)
             l.job_id, regexp_match(l.message, '^verified (\d+) files: (\d+) intact,') AS found
      FROM job_log l JOIN jobs j ON j.id = l.job_id
      WHERE j.kind = 'holding_verify' AND l.message ~ '^verified \d+ files: \d+ intact,'
      ORDER BY l.job_id, l.id DESC) f
WHERE hj.job_id = f.job_id;

-- NULL while it isn't in step.
ALTER TABLE following_libraries ADD COLUMN in_step_since timestamptz;
UPDATE following_libraries SET in_step_since = in_step_at WHERE behind_holdings = 0;
