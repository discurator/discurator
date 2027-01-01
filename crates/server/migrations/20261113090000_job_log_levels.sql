-- How serious each line of a job's log is, said by the server that writes
-- it rather than read back from its wording.
CREATE TYPE log_level AS ENUM ('info', 'warning', 'error');

ALTER TABLE job_log ADD COLUMN level log_level NOT NULL DEFAULT 'info';

-- The lines already there, from the forms the server wrote them in.
UPDATE job_log SET level = 'error'
 WHERE message ~ '^operation \d+ wasn''t done:'
    OR message LIKE 'failed:%'
    OR message LIKE 'the Agent said it succeeded, but%'
    OR message LIKE 'the Agent ended it in a way%';

UPDATE job_log SET level = 'warning'
 WHERE level = 'info'
   AND (message LIKE 'asked to stop%'
        OR message LIKE 'cancelled%'
        OR message LIKE 'later lines are left out%'
        -- Verifying a Holding: a file that isn't as the server knows it,
        -- and a count that isn't all intact.
        OR message LIKE '%: changed outside Discurator (its audio is the same)'
        OR message LIKE '%: its audio isn''t what it was'
        OR message LIKE '%: missing'
        OR (message LIKE 'verified % files: %'
            AND message NOT LIKE '%, 0 changed outside Discurator, 0 with other audio, 0 missing'));

ALTER TABLE job_log ALTER COLUMN level DROP DEFAULT;
