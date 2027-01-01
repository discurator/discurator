-- A Mirror verifies a Holding itself when its Agent refuses to change a file
-- of it that isn't what the server knows (#1286).
ALTER TABLE following_failures
    -- The Agent refused it when it last failed, and that may be for what
    -- became of the library's own file.
    ADD COLUMN refused boolean NOT NULL DEFAULT false,
    -- The verify made for that. Once for each version of the source's file.
    ADD COLUMN verify_job_id bigint REFERENCES jobs ON DELETE SET NULL;
CREATE INDEX following_failures_verify_job ON following_failures (verify_job_id)
    WHERE verify_job_id IS NOT NULL;

ALTER TABLE transfer_files
    -- As in following_failures, of its last failure.
    ADD COLUMN refused boolean NOT NULL DEFAULT false;
