-- Settling a job cut off by an Agent that stopped (#211): a job of `hash`
-- operations checks what is at the paths of the operation it was in, and
-- what it finds is recorded as that operation's outcome.
ALTER TYPE job_kind ADD VALUE 'settle_cut_off';

-- Which operation of which job a `settle_cut_off` job checks.
CREATE TABLE cut_off_checks (
    check_job_id bigint PRIMARY KEY REFERENCES jobs ON DELETE CASCADE,
    job_id bigint NOT NULL REFERENCES jobs ON DELETE CASCADE,
    operation integer NOT NULL CHECK (operation >= 0)
);
CREATE INDEX cut_off_checks_job_id ON cut_off_checks (job_id);
