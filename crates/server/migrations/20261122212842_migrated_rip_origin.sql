-- Migrated Rips (#581): the Rips `migrate-0.11` (#74, removed in #380)
-- made from Discurator 0.11's rip results. The next migration marks them:
-- a value added to an enum can't be used in the transaction that adds it.
ALTER TYPE rip_origin ADD VALUE 'migrated';
