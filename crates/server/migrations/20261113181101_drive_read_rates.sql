-- A Drive's read settings and its history of read rates (#350): what makes
-- a pass slow enough for the Agent to ask the drive for its speed again.

-- The read settings, sent to the Agent with every `start_rip`.
ALTER TABLE drives
    -- The speed to ask the drive for before every pass, as the Agent's
    -- `disc::Speed` reads it: none, full, max, drive, or 1 to 370 (times 1x).
    ADD COLUMN read_speed text NOT NULL DEFAULT 'max'
        -- A CASE, so that the cast only sees digits.
        CHECK (CASE
            WHEN read_speed IN ('none', 'full', 'max', 'drive') THEN true
            WHEN read_speed ~ '^[1-9][0-9]{0,2}$' THEN read_speed::integer <= 370
            ELSE false
        END),
    -- A stretch of clean reading under this percent of the Drive's usual
    -- rate where it is counts as slow. NULL doesn't go by the history.
    ADD COLUMN slow_below_percent smallint DEFAULT 70
        CHECK (slow_below_percent BETWEEN 1 AND 100),
    -- Where the Drive has no usual rate yet: slow under this many times 1x
    -- at the start of the disc, more further out. NULL finds nothing slow
    -- there.
    ADD COLUMN slow_below_times double precision DEFAULT 4
        CHECK (slow_below_times > 0 AND slow_below_times <= 370);

-- Each stretch of clean reading a Rip measured (`RipReport::read_rates`):
-- together, the history its Drive's usual rates come from
-- (`drives::read_rates`). They go with their Rip.
CREATE TABLE rip_read_rates (
    rip_id bigint NOT NULL REFERENCES rips ON DELETE CASCADE,
    -- The pass it was read in.
    pass text NOT NULL CHECK (pass IN ('test', 'copy', 'reread')),
    -- Its first sector, as the drive numbers them (0 where the program area
    -- starts), and its length.
    start_sector integer NOT NULL CHECK (start_sector >= 0),
    sectors integer NOT NULL CHECK (sectors > 0),
    -- How long the reader took for it.
    took_ms integer NOT NULL CHECK (took_ms > 0)
);
-- A Drive's history is its latest Rips' rates; also what deleting a Rip
-- cascades through.
CREATE INDEX rip_read_rates_rip ON rip_read_rates (rip_id);
