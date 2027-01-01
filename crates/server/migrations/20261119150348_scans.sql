-- Scans (#59, ADR 0010): an Admin's run over a Media library that
-- reconciles it with the disk, finds new albums as Found albums, and lists
-- every change it makes (`scans/`).

-- A Scan's job. Not used in this migration: a value added to an enum can't
-- be used in the transaction that adds it.
ALTER TYPE job_kind ADD VALUE 'library_scan';

-- A Holding's Extra files: logs, cues, playlists, notes, booklet scans.
-- Tracked and moved with it, never edited.
ALTER TYPE library_file_kind ADD VALUE 'extra';

-- The parts of the tree Scans and verify skip: globs relative to the root,
-- kept without a leading or trailing `/` (`discurator_protocol::Excluded`).
ALTER TABLE media_libraries
    ADD COLUMN excluded_paths text[] NOT NULL DEFAULT '{}';

CREATE TYPE scan_state AS ENUM ('running', 'succeeded', 'failed', 'cancelled');

CREATE TABLE scans (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    -- CASCADE: a Scan is about the library's tree, and means nothing
    -- without it.
    media_library_id bigint NOT NULL REFERENCES media_libraries ON DELETE CASCADE,
    -- Its `library_scan` job, which the Agent runs. SET NULL: deleting old
    -- jobs keeps what the Scan found.
    job_id bigint UNIQUE REFERENCES jobs ON DELETE SET NULL,
    started_by bigint REFERENCES users ON DELETE SET NULL,
    -- Where the review proposes new Digital Copies; NULL for none.
    collection_id bigint REFERENCES collections ON DELETE SET NULL,
    -- Whether matching asks MusicBrainz and Discogs, or only the Releases
    -- already here.
    look_up boolean NOT NULL DEFAULT true,
    -- The library's Excluded paths when it started: what its Agent skipped,
    -- and so what reconciling doesn't look for.
    excluded_paths text[] NOT NULL DEFAULT '{}',
    state scan_state NOT NULL DEFAULT 'running',
    -- Why it failed, for people.
    error text,
    -- What the Agent has sent so far.
    files bigint NOT NULL DEFAULT 0,
    bytes bigint NOT NULL DEFAULT 0,
    -- How the library was reconciled with what it found: counts by kind of
    -- change (`scans::Summary`). NULL until it succeeds.
    summary jsonb,
    created_at timestamptz NOT NULL DEFAULT now(),
    finished_at timestamptz,
    updated_at timestamptz NOT NULL DEFAULT now()
);
-- One running Scan per library.
CREATE UNIQUE INDEX scans_running ON scans (media_library_id) WHERE state = 'running';
CREATE INDEX scans_media_library_id ON scans (media_library_id, id);

-- The files a running Scan's Agent reported, until the Scan is reconciled
-- and they are gone.
CREATE TABLE scan_files (
    scan_id bigint NOT NULL REFERENCES scans ON DELETE CASCADE,
    -- Relative to the library's root.
    path text NOT NULL CHECK (path <> '' AND path NOT LIKE '/%'),
    size bigint NOT NULL CHECK (size >= 0),
    sha256 text NOT NULL CHECK (sha256 ~ '^[0-9a-f]{64}$'),
    audio_sha256 text CHECK (audio_sha256 ~ '^[0-9a-f]{64}$'),
    audio_format text,
    modified_at timestamptz,
    -- `[{name, value}]`, Vorbis comment names.
    tags jsonb NOT NULL DEFAULT '[]',
    -- `discurator_protocol::AudioProperties`, for an audio file.
    audio jsonb,
    PRIMARY KEY (scan_id, path)
);

-- `pending` waits for an Admin to confirm or ignore it; `confirmed` made a
-- Holding; `ignored` is skipped by later Scans until it is un-ignored.
CREATE TYPE found_album_state AS ENUM ('pending', 'confirmed', 'ignored');

CREATE TABLE found_albums (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    media_library_id bigint NOT NULL REFERENCES media_libraries ON DELETE CASCADE,
    -- The folder it is, or for loose files grouped by their album tag the
    -- folder they are in; relative to the root, '' for the root itself.
    folder text NOT NULL CHECK (folder NOT LIKE '/%'),
    -- '' for a whole folder; the album (and album artist) tags of loose
    -- files, which tell the groups in one folder apart.
    album_key text NOT NULL DEFAULT '',
    -- Whether it has `folder` to itself, every file under it its own, so
    -- its Holding can keep that folder. Loose files and sibling folders
    -- joined into one album don't: their Holding gets the folder the
    -- library's patterns name, and its paths are out of date.
    own_folder boolean NOT NULL DEFAULT true,
    state found_album_state NOT NULL DEFAULT 'pending',
    -- The latest Scan that found it.
    scan_id bigint REFERENCES scans ON DELETE SET NULL,
    -- What its tags say, for listing and searching.
    title text,
    album_artist text,
    track_count integer NOT NULL DEFAULT 0,
    disc_count integer NOT NULL DEFAULT 0,
    duration_ms bigint NOT NULL DEFAULT 0,
    size bigint NOT NULL DEFAULT 0,
    formats text[] NOT NULL DEFAULT '{}',
    -- The digest of its files' paths and hashes: a rescan that finds other
    -- files matches it again.
    files_digest text NOT NULL DEFAULT '',
    -- What matching suggested, best first (`scans::Suggestion`); NULL while
    -- it waits to be matched.
    suggestions jsonb,
    matched_at timestamptz,
    -- What an Admin chose for it, over the suggestion and the proposal
    -- (`scans::Choice`): NULL for none.
    release_choice jsonb,
    copy_choice jsonb,
    -- What confirming made.
    holding_id bigint REFERENCES holdings ON DELETE SET NULL,
    copy_id bigint REFERENCES copies ON DELETE SET NULL,
    confirmed_by bigint REFERENCES users ON DELETE SET NULL,
    confirmed_at timestamptz,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX found_albums_place ON found_albums (media_library_id, lower(folder), album_key);
CREATE INDEX found_albums_holding_id ON found_albums (holding_id) WHERE holding_id IS NOT NULL;
CREATE INDEX found_albums_copy_id ON found_albums (copy_id) WHERE copy_id IS NOT NULL;
-- Matching works through these, oldest first.
CREATE INDEX found_albums_unmatched ON found_albums (media_library_id, id)
    WHERE state = 'pending' AND matched_at IS NULL;

CREATE TABLE found_album_files (
    found_album_id bigint NOT NULL REFERENCES found_albums ON DELETE CASCADE,
    -- Relative to the library's root.
    path text NOT NULL CHECK (path <> '' AND path NOT LIKE '/%'),
    -- A track, its cover, or an Extra file.
    kind library_file_kind NOT NULL,
    size bigint NOT NULL CHECK (size >= 0),
    sha256 text NOT NULL CHECK (sha256 ~ '^[0-9a-f]{64}$'),
    audio_sha256 text CHECK (audio_sha256 ~ '^[0-9a-f]{64}$'),
    audio_format text,
    tags jsonb NOT NULL DEFAULT '[]',
    audio jsonb,
    -- A track's disc and track numbers, from its tags or its folder.
    disc integer,
    track integer,
    PRIMARY KEY (found_album_id, path)
);

-- What a Scan changed, or found changed, for its results.
CREATE TYPE scan_change_kind AS ENUM (
    -- A Holding whose files were all gone, forgotten.
    'forgotten',
    -- A file found elsewhere by its hash, and its row moved there.
    'moved',
    -- A file whose content isn't what the server knew.
    'changed',
    -- A file of a Holding that wasn't found.
    'missing',
    -- A new Found album, or one whose files changed.
    'found',
    -- A Found album whose files are gone.
    'gone'
);

CREATE TABLE scan_changes (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    scan_id bigint NOT NULL REFERENCES scans ON DELETE CASCADE,
    kind scan_change_kind NOT NULL,
    -- No foreign keys: what it names may be gone (a forgotten Holding).
    holding_id bigint,
    release_id bigint,
    found_album_id bigint,
    path text,
    from_path text,
    -- For people: "Holding 12 forgotten: its files were removed".
    message text NOT NULL
);
CREATE INDEX scan_changes_scan_id ON scan_changes (scan_id, id);
