-- How many times each Copy, Artist, Location, Collection and Media library
-- has been changed, so a save that started from an older one can be refused
-- instead of putting back what it saw, as Releases do (#200, #256).
ALTER TABLE copies ADD COLUMN revision bigint NOT NULL DEFAULT 1 CHECK (revision >= 1);
ALTER TABLE artists ADD COLUMN revision bigint NOT NULL DEFAULT 1 CHECK (revision >= 1);
ALTER TABLE locations ADD COLUMN revision bigint NOT NULL DEFAULT 1 CHECK (revision >= 1);
ALTER TABLE collections ADD COLUMN revision bigint NOT NULL DEFAULT 1 CHECK (revision >= 1);
ALTER TABLE media_libraries ADD COLUMN revision bigint NOT NULL DEFAULT 1 CHECK (revision >= 1);
