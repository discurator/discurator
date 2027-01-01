-- Holdings: the files of one Release in one Media library, the files the
-- server knows in each library (a Holding's, or a Rip's staged for
-- finishing), and the jobs that finish Rips into Holdings (`holdings/`).

-- What the server's own jobs are for. Not used in this migration: a value
-- added to an enum can't be used in the transaction that adds it.
ALTER TYPE job_kind ADD VALUE 'finish_rip';
ALTER TYPE job_kind ADD VALUE 'discard_rip';
ALTER TYPE job_kind ADD VALUE 'holding_cover';

-- Whether the Release's front cover is written beside its files as a
-- sidecar (`cover.jpg`), as `embed_front_cover` says whether it goes into
-- them.
ALTER TABLE media_libraries
    ADD COLUMN write_cover_sidecar boolean NOT NULL DEFAULT true;

-- The files of one Release in one Media library. A library can hold several
-- Holdings of one Release, each in its own folder.
CREATE TABLE holdings (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    -- RESTRICT: deleting a Release with files would leave them unaccounted
    -- for.
    release_id bigint NOT NULL,
    -- RESTRICT: deleting a library that has Holdings is a 409, since the
    -- files would be forgotten.
    media_library_id bigint NOT NULL,
    -- The distinguishing number the folder was rendered with (`{holding}`,
    -- or ` [n]`): 1 for the first Holding in its folder.
    number integer NOT NULL CHECK (number >= 1),
    -- The folder its files are named under, relative to the library's
    -- root: the Release's folder, with any Medium subfolders inside it.
    -- Unique in the library ignoring case, and no Holding's folder is inside
    -- another's (the server checks that, holding the library's lock).
    folder text NOT NULL CHECK (folder <> '' AND folder NOT LIKE '/%'),
    -- A Rip of one of its Media finished as a replacement in another
    -- library: its own files of that Medium are from an older Rip. Cleared
    -- when the Medium's files are replaced here too.
    newer_rip_id bigint,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT holdings_release FOREIGN KEY (release_id)
        REFERENCES releases ON DELETE RESTRICT,
    CONSTRAINT holdings_media_library FOREIGN KEY (media_library_id)
        REFERENCES media_libraries ON DELETE RESTRICT,
    CONSTRAINT holdings_newer_rip FOREIGN KEY (newer_rip_id)
        REFERENCES rips ON DELETE SET NULL,
    -- For library_files' foreign key, which keeps a file in its Holding's
    -- library.
    CONSTRAINT holdings_id_library UNIQUE (id, media_library_id)
);
CREATE UNIQUE INDEX holdings_folder ON holdings (media_library_id, lower(folder));
-- A Release's Holdings, by library.
CREATE INDEX holdings_release_id ON holdings (release_id, media_library_id);
CREATE INDEX holdings_newer_rip_id ON holdings (newer_rip_id) WHERE newer_rip_id IS NOT NULL;

-- What a file the server knows is.
CREATE TYPE library_file_kind AS ENUM ('track', 'cover');

-- Every file the server knows in a Media library, as the Agent last
-- reported it: a Holding's, or a Rip's tracks staged for finishing
-- (`holding_id` NULL, under `.discurator-staging/`). The jobs that change
-- them keep these rows in step with what they did (`holdings::files`).
CREATE TABLE library_files (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    media_library_id bigint NOT NULL,
    -- Relative to the library's root.
    path text NOT NULL CHECK (path <> '' AND path NOT LIKE '/%'),
    -- NULL while the file is a staged Rip's.
    holding_id bigint,
    kind library_file_kind NOT NULL,
    -- The Track a track file is of. SET NULL: an edit of the Release that
    -- drops the Track leaves the file, no longer of any Track.
    track_id bigint,
    -- The Rip it came from, when known (a file found by a scan has none).
    -- SET NULL: deleting a Rip's record leaves its files. A Rip whose files
    -- are still staged can't be deleted (`rips::delete`).
    rip_id bigint,
    size bigint NOT NULL CHECK (size >= 0),
    sha256 text NOT NULL CHECK (sha256 ~ '^[0-9a-f]{64}$'),
    -- A FLAC file's audio frames only.
    audio_sha256 text CHECK (audio_sha256 ~ '^[0-9a-f]{64}$'),
    -- The image (`image_files.sha256`) embedded as its front cover, when
    -- Discurator embedded one.
    embedded_cover text CHECK (embedded_cover ~ '^[0-9a-f]{64}$'),
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT library_files_media_library FOREIGN KEY (media_library_id)
        REFERENCES media_libraries ON DELETE RESTRICT,
    CONSTRAINT library_files_holding FOREIGN KEY (holding_id, media_library_id)
        REFERENCES holdings (id, media_library_id) ON DELETE CASCADE,
    CONSTRAINT library_files_track FOREIGN KEY (track_id)
        REFERENCES tracks ON DELETE SET NULL,
    CONSTRAINT library_files_rip FOREIGN KEY (rip_id)
        REFERENCES rips ON DELETE SET NULL,
    CONSTRAINT library_files_path UNIQUE (media_library_id, path),
    -- A staged file is a track of a Rip.
    CONSTRAINT library_files_staged CHECK (
        holding_id IS NOT NULL OR (kind = 'track' AND rip_id IS NOT NULL)
    )
);
CREATE INDEX library_files_holding_id ON library_files (holding_id) WHERE holding_id IS NOT NULL;
CREATE INDEX library_files_rip_id ON library_files (rip_id) WHERE rip_id IS NOT NULL;
CREATE INDEX library_files_track_id ON library_files (track_id) WHERE track_id IS NOT NULL;

-- How a staged Rip was finished: into a new Holding, replacing a Holding's
-- files of its Medium, or into another Holding beside the existing ones.
CREATE TYPE finish_outcome AS ENUM ('new', 'replace', 'alongside');

-- What a job of the server's own (finishing or discarding a Rip, writing a
-- Holding's cover) is about, so that its end can be settled
-- (`holdings::job_ended`).
CREATE TABLE holding_jobs (
    job_id bigint PRIMARY KEY REFERENCES jobs ON DELETE CASCADE,
    -- The Release whose files it changes.
    release_id bigint NOT NULL REFERENCES releases ON DELETE CASCADE,
    -- The Holding it puts files in; NULL for discarding a Rip, or once the
    -- Holding is gone.
    holding_id bigint REFERENCES holdings ON DELETE SET NULL,
    -- The Rip it finishes or discards.
    rip_id bigint REFERENCES rips ON DELETE SET NULL,
    -- For finishing.
    outcome finish_outcome
);
CREATE INDEX holding_jobs_holding_id ON holding_jobs (holding_id) WHERE holding_id IS NOT NULL;
CREATE INDEX holding_jobs_rip_id ON holding_jobs (rip_id) WHERE rip_id IS NOT NULL;
