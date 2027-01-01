-- Copying and moving Holdings between Media libraries (#57): locally on one
-- Agent, and as Transfers between Agents, relayed through the server's
-- spool (`transfers/`).

-- The jobs of a Transfer: copying files between two libraries on one
-- Agent, sending files to the server's spool, and fetching them from it.
-- Not used in this migration: a value added to an enum can't be used in the
-- transaction that adds it.
ALTER TYPE job_kind ADD VALUE 'transfer_copy';
ALTER TYPE job_kind ADD VALUE 'transfer_upload';
ALTER TYPE job_kind ADD VALUE 'transfer_download';
ALTER TYPE job_kind ADD VALUE 'transfer_clear_spool';

-- Bulk copies and moves, to the bulk job's target library.
ALTER TYPE bulk_job_action ADD VALUE 'copy';
ALTER TYPE bulk_job_action ADD VALUE 'move';
ALTER TABLE bulk_jobs
    ADD COLUMN target_media_library_id bigint REFERENCES media_libraries ON DELETE CASCADE;

-- A job copying between two libraries on one Agent reads from a second
-- library: its id, and the root it was planned against.
ALTER TABLE jobs
    ADD COLUMN source_media_library_id bigint REFERENCES media_libraries ON DELETE SET NULL,
    ADD COLUMN source_root_path text;

-- A moved Holding takes its copy's library, folder and files, and the copy
-- the Holding's, in one transaction: the files' rows follow their Holding's
-- library only by the end of it.
ALTER TABLE library_files ALTER CONSTRAINT library_files_holding DEFERRABLE INITIALLY IMMEDIATE;

-- What a Transfer does: copy a Holding to another library (a second Holding
-- of its Release), move it there (the same Holding), or deliver a Rip
-- staged in a ripping Agent's spool to the library it is for.
CREATE TYPE transfer_kind AS ENUM ('copy', 'move', 'rip');

-- `copying` until every file is placed; for a move, `removing` while the
-- old files go to the source library's trash; then `succeeded`. `failed`
-- says why in `error`, and can be retried; `cancelled` stops it.
CREATE TYPE transfer_state AS ENUM ('copying', 'removing', 'succeeded', 'failed', 'cancelled');

CREATE TABLE transfers (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    kind transfer_kind NOT NULL,
    -- Between two Agents, through the server's spool; otherwise a copy on
    -- one Agent.
    relayed boolean NOT NULL,
    source_agent_id bigint NOT NULL REFERENCES agents ON DELETE CASCADE,
    -- NULL for a Rip, which comes from the Agent's spool.
    source_media_library_id bigint REFERENCES media_libraries ON DELETE CASCADE,
    target_media_library_id bigint NOT NULL REFERENCES media_libraries ON DELETE CASCADE,
    -- The Holding copied or moved, and the Holding its files go into: for a
    -- copy a new one, for a move the same one once it has switched.
    holding_id bigint REFERENCES holdings ON DELETE SET NULL,
    target_holding_id bigint REFERENCES holdings ON DELETE SET NULL,
    -- For a Rip: it, and its folder in the Agent's spool.
    rip_id bigint REFERENCES rips ON DELETE CASCADE,
    spool_name text,
    -- For a move: files left behind in the old folder that go to the trash
    -- (`[{path, sha256}]`, relative to the source root), as the dry run
    -- listed them.
    trash jsonb NOT NULL DEFAULT '[]',
    state transfer_state NOT NULL DEFAULT 'copying',
    error text,
    -- Set while a move's Holding has switched to the target library.
    switched boolean NOT NULL DEFAULT false,
    created_by bigint REFERENCES users ON DELETE SET NULL,
    bulk_job_id bigint REFERENCES bulk_jobs ON DELETE SET NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    finished_at timestamptz,
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX transfers_unfinished ON transfers (id) WHERE state IN ('copying', 'removing');
CREATE INDEX transfers_holding_id ON transfers (holding_id) WHERE holding_id IS NOT NULL;

-- `pending`, `sending` (an upload job has it), `sent` (the server's spool
-- has all of it, its hash checked), `fetching` (a download or copy job has
-- it), `placed` (at the destination, its hash checked).
CREATE TYPE transfer_file_state AS ENUM ('pending', 'sending', 'sent', 'fetching', 'placed');

CREATE TABLE transfer_files (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    transfer_id bigint NOT NULL REFERENCES transfers ON DELETE CASCADE,
    position integer NOT NULL CHECK (position >= 0),
    -- Absolute on the source Agent (a library's root or its spool).
    from_path text NOT NULL,
    -- Relative to the target library's root.
    to_path text NOT NULL,
    kind library_file_kind NOT NULL,
    track_id bigint REFERENCES tracks ON DELETE SET NULL,
    rip_id bigint REFERENCES rips ON DELETE SET NULL,
    size bigint NOT NULL CHECK (size >= 0),
    sha256 text NOT NULL,
    audio_sha256 text,
    audio_format text,
    embedded_cover text,
    tags_sha256 text,
    state transfer_file_state NOT NULL DEFAULT 'pending',
    -- The job that has it, while sending or fetching.
    job_id bigint REFERENCES jobs ON DELETE SET NULL,
    -- How often an Agent refused or failed it, and why last.
    failures integer NOT NULL DEFAULT 0,
    message text,
    UNIQUE (transfer_id, position)
);
CREATE INDEX transfer_files_job_id ON transfer_files (job_id) WHERE job_id IS NOT NULL;

-- The jobs each Transfer planned, to follow them up when they end.
CREATE TABLE transfer_jobs (
    job_id bigint PRIMARY KEY REFERENCES jobs ON DELETE CASCADE,
    transfer_id bigint NOT NULL REFERENCES transfers ON DELETE CASCADE
);
CREATE INDEX transfer_jobs_transfer_id ON transfer_jobs (transfer_id);

-- A bulk item's Transfer.
ALTER TABLE bulk_job_items ADD COLUMN transfer_id bigint REFERENCES transfers ON DELETE SET NULL;

-- A bulk item made into a Transfer rather than a job.
ALTER TYPE bulk_item_state ADD VALUE 'transfer';

-- For a move: the Holding that took the old files when the moved one
-- switched to the target library, which the removing job trashes and
-- forgets.
ALTER TABLE transfers ADD COLUMN old_holding_id bigint REFERENCES holdings ON DELETE SET NULL;

-- For a Rip: its report, whose files become staged files of the target
-- library once they are all there.
ALTER TABLE transfers ADD COLUMN report jsonb;
