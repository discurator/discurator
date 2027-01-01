-- Rips: the successful extractions of Discs, as the Agents report them
-- (`rips.rs`), from which each Disc's and Copy's rip state follows.

-- How far a Rip can be trusted (`discurator_protocol::Verdict`), declared
-- best to worst, so `min()` gives a Disc's best Rip and `max()` the worst of
-- those. (`condition` is declared the other way round: there `min()` is the
-- worst grade.)
CREATE TYPE verdict AS ENUM ('accurate', 'secure', 'suspect');

-- One successful extraction of a Disc. A Disc can have several.
CREATE TABLE rips (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    -- RESTRICT: a Rip is history that mustn't vanish as a side effect, so
    -- deleting a Copy with Rips (whose Discs would cascade here) is a 409
    -- until its Rips are deleted (`copies::delete`). Release edits never
    -- delete a Disc.
    disc_id bigint NOT NULL,
    -- The Drive it was ripped in. SET NULL: deleting an Agent deletes its
    -- Drives, and its Rips stay, with what the Drive was below.
    drive_id bigint,
    -- What the Drive said it was when it made the Rip.
    drive_vendor text NOT NULL,
    drive_model text NOT NULL,
    -- The read offset it was ripped with, in samples.
    read_offset integer NOT NULL CHECK (read_offset BETWEEN -10000 AND 10000),
    -- `Verdict::of` the verification, as the server worked it out; the same
    -- as `verification->>'verdict'`, which the server writes from it.
    verdict verdict NOT NULL,
    -- The `RipVerification`: both databases' lookups, and each track's
    -- checksums and matches, as the Agent reported them.
    verification jsonb NOT NULL CHECK (jsonb_typeof(verification) = 'object'),
    -- The rip log, as written beside the files. In the database rather than
    -- on the data volume: it is a few kilobytes of text (at most 1 MiB),
    -- stored and deleted with the Rip in one transaction, backed up with the
    -- rest, and TOAST keeps it out of the way of queries that don't read it.
    log text NOT NULL,
    -- When the server recorded it, by the server's clock.
    ripped_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT rips_disc FOREIGN KEY (disc_id) REFERENCES discs ON DELETE RESTRICT,
    CONSTRAINT rips_drive FOREIGN KEY (drive_id) REFERENCES drives ON DELETE SET NULL
);
-- A Disc's best Rip is one probe; also what deleting a Disc checks.
CREATE INDEX rips_disc_verdict ON rips (disc_id, verdict);
-- What deleting a Drive (with its Agent) updates.
CREATE INDEX rips_drive_id ON rips (drive_id) WHERE drive_id IS NOT NULL;
