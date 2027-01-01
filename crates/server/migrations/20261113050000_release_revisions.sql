-- How many times each Release has been saved, so a save that started from an
-- older one can be refused instead of putting back what it saw (#200).
ALTER TABLE releases ADD COLUMN revision bigint NOT NULL DEFAULT 1 CHECK (revision >= 1);
