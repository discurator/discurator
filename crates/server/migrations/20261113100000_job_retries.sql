-- A job made to carry out the rest of a failed or cancelled one, from the
-- first operation that wasn't done. SET NULL: a retry outlives the job it
-- retried. A job is retried once; a retry that fails is retried in turn.
ALTER TABLE jobs ADD COLUMN retry_of bigint REFERENCES jobs ON DELETE SET NULL;
CREATE UNIQUE INDEX jobs_retry_of ON jobs (retry_of) WHERE retry_of IS NOT NULL;
