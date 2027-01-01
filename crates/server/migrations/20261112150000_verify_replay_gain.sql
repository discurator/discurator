-- Verifying a Holding's files against what the server knows, and
-- ReplayGain (`holdings::verify`, `holdings::replay_gain`).

-- Not used in this migration: a value added to an enum can't be used in the
-- transaction that adds it.
ALTER TYPE job_kind ADD VALUE 'holding_verify';
ALTER TYPE job_kind ADD VALUE 'holding_loudness';
ALTER TYPE job_kind ADD VALUE 'holding_replay_gain';

-- What the last check of a file on the disk found (a `hash` operation),
-- against the hashes the row has.
CREATE TYPE file_verification AS ENUM (
    -- The file is as the row says.
    'intact',
    -- Another file than the row's, with the same audio: its tags or
    -- pictures were changed outside Discurator. For a file that isn't
    -- FLAC, any change.
    'changed',
    -- A FLAC file whose audio isn't the row's, or isn't FLAC any more.
    'audio_changed',
    -- Nothing there, or something that isn't a file.
    'missing'
);

-- The row keeps the hashes it had: a check reports, it doesn't guess which
-- is right. The columns say what the last check found, and when.
ALTER TABLE library_files
    ADD COLUMN verification file_verification,
    ADD COLUMN verified_at timestamptz,
    -- The job that checked it; SET NULL if that job is ever deleted.
    ADD COLUMN verified_by bigint REFERENCES jobs ON DELETE SET NULL,
    ADD CONSTRAINT library_files_verified CHECK (
        (verification IS NULL) = (verified_at IS NULL)
    );
CREATE INDEX library_files_verified_by ON library_files (verified_by)
    WHERE verified_by IS NOT NULL;
