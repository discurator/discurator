-- Keeping a Holding's files in step with its Release (#58): rewriting
-- their tags when the Release changes, and moving them where the library's
-- patterns now name them, on request.
ALTER TYPE job_kind ADD VALUE 'holding_retag';
ALTER TYPE job_kind ADD VALUE 'holding_rename';

-- The Release (or what its tags are made from) changed while another job
-- on the Holding's files was still to end, so the rewrite of its tags waits
-- for that one: it is planned once the Holding has no job left.
ALTER TABLE holdings ADD COLUMN tags_stale boolean NOT NULL DEFAULT false;
