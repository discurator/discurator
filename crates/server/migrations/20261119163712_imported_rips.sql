-- Imported Rips (#501, ADR 0011): a Rip made from files a Scan found and
-- their ripper's log, with a Verdict of our own. A Rip belongs to a Medium,
-- and to a Disc only when it is somebody's own CD.

-- Checking a Holding's files for its Imported Rips. Not used in this
-- migration: a value added to an enum can't be used in the transaction
-- that adds it.
ALTER TYPE job_kind ADD VALUE 'holding_rip_check';

-- Ripped in a Drive, or imported from files and their log.
CREATE TYPE rip_origin AS ENUM ('ripped', 'imported');

ALTER TABLE rips
    ADD COLUMN medium_id bigint,
    ADD COLUMN origin rip_origin NOT NULL DEFAULT 'ripped',
    -- The ripper its log names, for an Imported Rip: `Exact Audio Copy
    -- V1.6`.
    ADD COLUMN engine text,
    -- What its log claims (`scans::logs::RipLog`): the TOC, each track's
    -- CRCs and the AccurateRip results it says it got. Shown, never trusted.
    ADD COLUMN log_claim jsonb,
    -- Each track's file against the log's CRC (`scans::imported::
    -- FilesAsRipped`).
    ADD COLUMN files_as_ripped jsonb,
    -- The Holding whose files it was made from. SET NULL: the Rip stays as
    -- history when the Holding goes.
    ADD COLUMN holding_id bigint REFERENCES holdings ON DELETE SET NULL;

UPDATE rips r SET medium_id = d.medium_id FROM discs d WHERE d.id = r.disc_id;

ALTER TABLE rips
    ALTER COLUMN medium_id SET NOT NULL,
    -- CASCADE: a Rip of a Medium the Release no longer has means nothing. A
    -- Disc's Rips keep its Medium anyway: a Medium with Discs isn't deleted.
    ADD CONSTRAINT rips_medium FOREIGN KEY (medium_id) REFERENCES media ON DELETE CASCADE,
    ALTER COLUMN disc_id DROP NOT NULL,
    -- An Imported Rip's drive and offset are what its log says, if it says.
    ALTER COLUMN drive_vendor DROP NOT NULL,
    ALTER COLUMN drive_model DROP NOT NULL,
    ALTER COLUMN read_offset DROP NOT NULL,
    ADD CONSTRAINT rips_ripped_in_a_drive CHECK (
        origin = 'imported'
        OR (disc_id IS NOT NULL AND drive_vendor IS NOT NULL AND drive_model IS NOT NULL
            AND read_offset IS NOT NULL)
    );
CREATE INDEX rips_medium_id ON rips (medium_id);
CREATE INDEX rips_holding_id ON rips (holding_id) WHERE holding_id IS NOT NULL;

-- The text of the rip logs, cue sheets and AccurateRip reports a Scan
-- found.
ALTER TABLE scan_files ADD COLUMN text text;
ALTER TABLE found_album_files ADD COLUMN text text;
-- The logs among a Found album's Extra files, read (`scans::logs`).
ALTER TABLE found_albums ADD COLUMN logs jsonb NOT NULL DEFAULT '[]';

-- What each `check_rip` operation of a `holding_rip_check` job is for, and
-- what came of it.
CREATE TABLE rip_checks (
    job_id bigint NOT NULL REFERENCES jobs ON DELETE CASCADE,
    operation integer NOT NULL CHECK (operation >= 0),
    holding_id bigint REFERENCES holdings ON DELETE CASCADE,
    medium_id bigint NOT NULL REFERENCES media ON DELETE CASCADE,
    -- The Disc the Imported Rip goes on: somebody's own CD, the files of a
    -- physical Copy. NULL for a Medium alone.
    disc_id bigint REFERENCES discs ON DELETE SET NULL,
    -- The log it was checked against, if any: where, its text, what it
    -- claims.
    log_path text,
    log text,
    log_claim jsonb,
    -- The Holding's track files of the Medium, in track order.
    file_ids bigint[] NOT NULL,
    -- The Imported Rip it made, or why it made none.
    rip_id bigint REFERENCES rips ON DELETE SET NULL,
    note text,
    PRIMARY KEY (job_id, operation)
);
CREATE INDEX rip_checks_holding_id ON rip_checks (holding_id, medium_id, job_id);
