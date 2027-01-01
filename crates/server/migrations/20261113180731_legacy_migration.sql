-- The migration from Discurator 0.11 (`legacy/`, `discurator-server
-- migrate-0.11`): one row once it has run, so that running it again finds
-- the database migrated and changes nothing. The migration writes this row
-- in the same transaction as everything else, so it is there exactly when
-- the migrated data is.
CREATE TABLE legacy_migration (
    -- At most one row: a database is migrated from 0.11 once.
    id smallint PRIMARY KEY DEFAULT 1 CHECK (id = 1),
    -- The Collection it migrated the old Copies into. Deleting it (once its
    -- Copies are gone) forgets the migration.
    collection_id bigint NOT NULL REFERENCES collections ON DELETE CASCADE,
    -- The old database's Alembic revision.
    old_revision text NOT NULL,
    -- How many Releases and Copies it made.
    releases integer NOT NULL,
    copies integer NOT NULL,
    migrated_at timestamptz NOT NULL DEFAULT now()
);
