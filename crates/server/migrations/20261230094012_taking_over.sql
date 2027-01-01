-- A Mirror takes over from its source library (#1177, ADR 0021).

ALTER TABLE media_libraries
    -- The library that followed this one and became an ordinary one in its
    -- place. NULL again once this one follows another. SET NULL: that one was
    -- deleted.
    ADD COLUMN taken_over_by bigint
        CONSTRAINT media_libraries_taken_over_by REFERENCES media_libraries ON DELETE SET NULL,
    ADD CONSTRAINT media_libraries_not_taken_over_by_itself CHECK (taken_over_by <> id);
CREATE INDEX media_libraries_taken_over_by_id ON media_libraries (taken_over_by)
    WHERE taken_over_by IS NOT NULL;
