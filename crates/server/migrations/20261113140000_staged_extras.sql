-- The other files an Agent staged with a Rip's tracks (#51): its cue sheet
-- and rip log, which finishing or discarding the Rip trashes so the staging
-- folder can go. Each is {"path": <relative to the library's root>,
-- "sha256": <hex>}; one leaves the list when a job trashes it, so a finish
-- that stopped part way doesn't try again.
ALTER TABLE rips ADD COLUMN staged_extras jsonb NOT NULL DEFAULT '[]';
