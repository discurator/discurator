-- Rip sessions (#53): the ripping of one Disc in one Drive, from inserting
-- it to the finished files. A session starts when the Drive's Agent reports
-- a disc in it, and keeps the disc's TOC; a User picks the Disc it is and
-- the Media library, and starts the Rip; the Agent's progress, Rip report
-- or end come back to it. See `rip_sessions.rs`.

CREATE TYPE rip_session_state AS ENUM (
    -- The disc is in, waiting for a User to start a Rip.
    'inserted',
    'ripping',
    -- The Rip is recorded (`rip_id`).
    'ripped',
    'cancelled',
    -- The Rip didn't make it, or the Agent stopped it (`message`).
    'failed'
);

CREATE TABLE rip_sessions (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    drive_id bigint NOT NULL REFERENCES drives ON DELETE CASCADE,
    state rip_session_state NOT NULL DEFAULT 'inserted',
    -- The disc, as the Agent read it.
    musicbrainz_id text NOT NULL CHECK (musicbrainz_id ~ '^[A-Za-z0-9._]{27}-$'),
    -- MusicBrainz's `toc`: first and last track, lead-out, track starts.
    toc text NOT NULL,
    tracks smallint[] NOT NULL,
    htoa_sectors integer,
    mcn text,
    -- [{"track": 1, "isrc": "..."}].
    isrcs jsonb NOT NULL DEFAULT '[]',
    -- When the disc came out; NULL while it is in the Drive.
    removed_at timestamptz,
    -- What a User chose when starting the Rip: the Disc, the library, how
    -- to finish (`{"outcome": "new" | "alongside" | "replace",
    -- "holding_id": ...}`), and which command started it.
    disc_id bigint REFERENCES discs ON DELETE SET NULL,
    media_library_id bigint REFERENCES media_libraries ON DELETE SET NULL,
    finish jsonb,
    command_id bigint,
    started_by bigint REFERENCES users ON DELETE SET NULL,
    -- The Agent's latest progress, while ripping.
    progress jsonb,
    rip_id bigint REFERENCES rips ON DELETE SET NULL,
    message text,
    inserted_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);

-- One disc in a Drive, and one Rip running in it, at a time.
CREATE UNIQUE INDEX rip_sessions_in_drive ON rip_sessions (drive_id) WHERE removed_at IS NULL;
CREATE UNIQUE INDEX rip_sessions_ripping ON rip_sessions (drive_id) WHERE state = 'ripping';
CREATE INDEX rip_sessions_disc_id ON rip_sessions (disc_id);
CREATE INDEX rip_sessions_rip_id ON rip_sessions (rip_id);
CREATE INDEX rip_sessions_media_library_id ON rip_sessions (media_library_id);
CREATE INDEX rip_sessions_started_by ON rip_sessions (started_by);

-- The library a Drive last ripped into: the one to suggest next, when the
-- Disc's Collection has no default.
ALTER TABLE drives ADD COLUMN last_media_library_id bigint REFERENCES media_libraries ON DELETE SET NULL;
CREATE INDEX drives_last_media_library_id ON drives (last_media_library_id);
