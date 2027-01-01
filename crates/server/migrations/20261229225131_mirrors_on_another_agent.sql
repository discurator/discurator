-- Mirrors on another Agent than their source (#1171, ADR 0021): what one
-- lacks goes through the server's spool as a Transfer of its own kind, whose
-- files go to the source's own paths in a Holding the Mirror has.
-- Not used in this migration: a value added to an enum can't be used in the
-- transaction that adds it.
ALTER TYPE transfer_kind ADD VALUE 'follow';

ALTER TABLE transfer_files
    -- The version of the file at its destination that it takes the place of,
    -- and whether that one is kept in the trash.
    ADD COLUMN replaces_sha256 text CHECK (replaces_sha256 ~ '^[0-9a-f]{64}$'),
    ADD COLUMN keeps_replaced boolean NOT NULL DEFAULT false,
    -- Where in the trash, relative to the library's root: set when its first
    -- fetch is planned and kept after, so that one carried out again finds
    -- what an earlier one kept.
    ADD COLUMN kept_path text;

-- The one under way to a following library.
CREATE INDEX transfers_target_copying ON transfers (target_media_library_id)
    WHERE state = 'copying';
