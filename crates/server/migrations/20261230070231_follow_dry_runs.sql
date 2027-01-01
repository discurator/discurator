-- Following a library with a folder that has files already (#1176,
-- ADR 0021): the dry run that says what would become of them, before an
-- Admin confirms it (`following::dry_run`).

-- Reading the folder. Not used in this migration: a value added to an enum
-- can't be used in the transaction that adds it.
ALTER TYPE job_kind ADD VALUE 'follow_dry_run';

CREATE TYPE follow_dry_run_state AS ENUM (
    -- The library's Agent is reading the folder, or will once it can.
    'reading',
    -- It is worked out, and waits for an Admin.
    'waiting',
    -- An Admin confirmed it, and the folder is looked at once more.
    'confirming',
    -- The folder couldn't be read (`error`).
    'failed',
    -- The library follows.
    'started'
);

-- Numbers every answer of any dry run, so that nobody confirms another one
-- than they were shown.
CREATE SEQUENCE follow_dry_run_revisions;

CREATE TABLE following_dry_runs (
    -- One per library: the latest.
    media_library_id bigint PRIMARY KEY REFERENCES media_libraries ON DELETE CASCADE,
    -- What it is to follow, or does already if it was made for that.
    kind following_kind NOT NULL,
    source_media_library_id bigint NOT NULL REFERENCES media_libraries ON DELETE CASCADE,
    -- The library was made to follow, so it does, but nothing is copied
    -- before this has ended; cancelling deletes it.
    new_library boolean NOT NULL,
    -- For one that wasn't: the settings it is to start with
    -- (`following::FollowsInput`).
    follows jsonb,
    state follow_dry_run_state NOT NULL DEFAULT 'reading',
    error text,
    -- The job reading the folder, or looking at it; NULL while none is.
    job_id bigint UNIQUE REFERENCES jobs ON DELETE SET NULL,
    -- How often in a row its Agent was cut off without getting further.
    cut_off integer NOT NULL DEFAULT 0,
    -- The files in the folder as it was listed before it was read, and what
    -- changes when any of them does. NULL until it is.
    listing text CHECK (listing ~ '^[0-9a-f]{64}$'),
    total_files bigint,
    total_bytes bigint,
    -- Those read so far, and how many of them by earlier jobs.
    files bigint NOT NULL DEFAULT 0,
    bytes bigint NOT NULL DEFAULT 0,
    files_before bigint NOT NULL DEFAULT 0,
    -- The answer: its number, a hash of all of it, and the counts
    -- (`following::dry_run::Summary`).
    revision bigint,
    digest text,
    summary jsonb,
    -- What changed since an earlier answer: `folder` or `source`.
    changed text CHECK (changed IN ('folder', 'source')),
    created_by bigint REFERENCES users ON DELETE SET NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    worked_out_at timestamptz,
    confirmed_by bigint REFERENCES users ON DELETE SET NULL,
    finished_at timestamptz,
    CONSTRAINT following_dry_runs_not_itself CHECK (source_media_library_id <> media_library_id),
    CONSTRAINT following_dry_runs_listed CHECK (
        (listing IS NULL) = (total_files IS NULL) AND (listing IS NULL) = (total_bytes IS NULL)),
    CONSTRAINT following_dry_runs_answered CHECK (
        (revision IS NULL) = (summary IS NULL) AND (revision IS NULL) = (digest IS NULL)
        AND (state NOT IN ('waiting', 'confirming') OR revision IS NOT NULL))
);
CREATE INDEX following_dry_runs_source_id ON following_dry_runs (source_media_library_id);
CREATE INDEX following_dry_runs_created_by ON following_dry_runs (created_by)
    WHERE created_by IS NOT NULL;
CREATE INDEX following_dry_runs_confirmed_by ON following_dry_runs (confirmed_by)
    WHERE confirmed_by IS NOT NULL;

-- The files it found, until it has ended.
CREATE TABLE following_dry_run_files (
    media_library_id bigint NOT NULL REFERENCES following_dry_runs ON DELETE CASCADE,
    -- Relative to the library's root.
    path text NOT NULL CHECK (path <> '' AND path NOT LIKE '/%'),
    -- In the order the Agent reads them, to go on after the last.
    position bigint GENERATED ALWAYS AS IDENTITY,
    size bigint NOT NULL CHECK (size >= 0),
    sha256 text NOT NULL CHECK (sha256 ~ '^[0-9a-f]{64}$'),
    audio_sha256 text CHECK (audio_sha256 ~ '^[0-9a-f]{64}$'),
    audio_format text,
    writable boolean,
    PRIMARY KEY (media_library_id, path)
);
CREATE INDEX following_dry_run_files_position ON following_dry_run_files
    (media_library_id, position);

CREATE TYPE follow_dry_run_file AS ENUM (
    'kept', 'moved', 'copied', 'replaced', 'left_alone', 'removed');

-- What would become of each, and of what the source has and it hasn't.
CREATE TABLE following_dry_run_changes (
    media_library_id bigint NOT NULL REFERENCES following_dry_runs ON DELETE CASCADE,
    -- By path.
    position integer NOT NULL,
    kind follow_dry_run_file NOT NULL,
    path text NOT NULL,
    -- Where it is now, if that is elsewhere.
    from_path text,
    size bigint NOT NULL,
    -- How much of it is brought from the source.
    bytes bigint NOT NULL,
    -- The size of the file that goes to the trash for it.
    replaces_size bigint,
    -- Not a reference: only to show it.
    release_id bigint,
    PRIMARY KEY (media_library_id, position)
);
CREATE INDEX following_dry_run_changes_kind ON following_dry_run_changes
    (media_library_id, kind, position);

-- The library's Holdings that its source hasn't got.
CREATE TABLE following_dry_run_removals (
    media_library_id bigint NOT NULL REFERENCES following_dry_runs ON DELETE CASCADE,
    holding_id bigint NOT NULL REFERENCES holdings ON DELETE CASCADE,
    files bigint NOT NULL,
    bytes bigint NOT NULL,
    PRIMARY KEY (media_library_id, holding_id)
);
CREATE INDEX following_dry_run_removals_holding_id ON following_dry_run_removals (holding_id);

-- The files that were in a following library's folder before it followed, and
-- aren't its source's: they go to its trash when they are replaced, whatever
-- they are, since nobody else may have them. One is only that while its row
-- has the hash it had then.
CREATE TABLE following_foreign_files (
    library_file_id bigint PRIMARY KEY REFERENCES library_files ON DELETE CASCADE,
    sha256 text NOT NULL
);
