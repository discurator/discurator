-- Migrated Rips (#581). `migrate-0.11` (#74, removed in #380) made a Rip of
-- each Disc 0.11 had ripped, though 0.11 kept no Drive, read offset,
-- checksums or log, only the verdict: it stored placeholders (no Drive, an
-- empty vendor and model, offset 0, zero checksums and no clean passes) and
-- a log saying so. Nothing else writes a Rip with all of these, so they are
-- what finds them: from now on `origin` says it.

-- A Migrated Rip, like an Imported one, has no Drive or offset on record.
-- It is always of a Disc.
ALTER TABLE rips DROP CONSTRAINT rips_ripped_in_a_drive;

UPDATE rips
SET origin = 'migrated', drive_vendor = NULL, drive_model = NULL, read_offset = NULL
WHERE origin = 'ripped'
  AND drive_id IS NULL
  AND drive_vendor = ''
  AND drive_model = ''
  AND read_offset = 0
  AND verification -> 'ctdb' ->> 'message' = 'not looked up: ripped before Discurator 1.0'
  AND log LIKE 'Migrated from Discurator 0.11, %';

ALTER TABLE rips ADD CONSTRAINT rips_ripped_in_a_drive CHECK (
    origin = 'imported'
    OR (origin = 'migrated' AND disc_id IS NOT NULL)
    OR (disc_id IS NOT NULL AND drive_vendor IS NOT NULL AND drive_model IS NOT NULL
        AND read_offset IS NOT NULL)
);
