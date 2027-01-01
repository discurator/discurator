-- Mirrors on the source library's Agent (#441, ADR 0021): the jobs that keep
-- one in step, and what they couldn't do.

-- Bringing one Holding of a following library in step with its source's.
ALTER TYPE job_kind ADD VALUE 'mirror_holding';
-- Moving the files of a Holding the source no longer has to the trash.
ALTER TYPE job_kind ADD VALUE 'mirror_removal';

ALTER TABLE following_libraries
    -- When the server looks at it next for work: soon after its source
    -- changed, or when a file that failed is tried again. NULL: nothing to
    -- wait for.
    ADD COLUMN look_at timestamptz DEFAULT now(),
    -- Its jobs in a row that ended without doing anything, and until when it
    -- rests because of them (a full disk) or because one was cancelled.
    ADD COLUMN stalled integer NOT NULL DEFAULT 0 CHECK (stalled >= 0),
    ADD COLUMN rests_until timestamptz;
CREATE INDEX following_libraries_look_at ON following_libraries (look_at)
    WHERE look_at IS NOT NULL;

-- A Mirror always empties its trash in the end.
UPDATE media_libraries l SET trash_retention_days = 30
FROM following_libraries f
WHERE f.media_library_id = l.id AND f.kind = 'mirror' AND l.trash_retention_days IS NULL;

-- The jobs of following libraries.
CREATE TABLE following_jobs (
    job_id bigint PRIMARY KEY REFERENCES jobs ON DELETE CASCADE,
    media_library_id bigint NOT NULL REFERENCES media_libraries ON DELETE CASCADE,
    -- What its Holding became, when it was forgotten while the job ran: the
    -- files the job still puts there are this one's.
    removed_holding_id bigint REFERENCES removed_holdings ON DELETE SET NULL
);
CREATE INDEX following_jobs_library ON following_jobs (media_library_id);
CREATE INDEX following_jobs_removed ON following_jobs (removed_holding_id)
    WHERE removed_holding_id IS NOT NULL;

-- What each operation on a file is for, so that its end is recorded without
-- asking what the source has by then.
CREATE TABLE following_job_files (
    job_id bigint NOT NULL REFERENCES following_jobs ON DELETE CASCADE,
    operation integer NOT NULL CHECK (operation >= 0),
    -- Relative to the library's root: where the file goes, or where one that
    -- isn't wanted is.
    path text NOT NULL,
    sha256 text NOT NULL CHECK (sha256 ~ '^[0-9a-f]{64}$'),
    -- As the source's row had them, for a file copied; NULL for one that
    -- only moves. No foreign keys, as either may be gone by then.
    kind library_file_kind,
    track_id bigint,
    rip_id bigint,
    embedded_cover text,
    tags_sha256 text,
    PRIMARY KEY (job_id, operation)
);

-- The files a following library couldn't bring in step, until they are.
CREATE TABLE following_failures (
    media_library_id bigint NOT NULL REFERENCES media_libraries ON DELETE CASCADE,
    path text NOT NULL,
    -- What was to be there, or to go: another version starts afresh.
    sha256 text NOT NULL,
    -- The following library's Holding it is in, while that has any files.
    holding_id bigint REFERENCES holdings ON DELETE SET NULL,
    failures integer NOT NULL CHECK (failures >= 1),
    message text NOT NULL,
    failed_at timestamptz NOT NULL DEFAULT now(),
    next_try_at timestamptz NOT NULL,
    PRIMARY KEY (media_library_id, path)
);
CREATE INDEX following_failures_holding ON following_failures (holding_id)
    WHERE holding_id IS NOT NULL;
