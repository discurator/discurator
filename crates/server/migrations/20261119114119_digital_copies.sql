-- Digital Copies (ADR 0009, #498): a Copy is physical, with a Disc per
-- Medium as before, or Digital, which is files and has no Discs, no sleeve
-- and no Discogs folder. Every Copy so far is physical. A Copy's kind never
-- changes: delete it and add the other kind. Left out of an INSERT, it is
-- physical, as every Copy was.
CREATE TYPE copy_kind AS ENUM ('physical', 'digital');

ALTER TABLE copies
    ADD COLUMN kind copy_kind NOT NULL DEFAULT 'physical',
    ADD CONSTRAINT copies_digital_has_no_sleeve CHECK (
        kind = 'physical'
        OR (sleeve_condition IS NULL AND sleeve_type IS NULL AND discogs_folder_id IS NULL)
    ),
    -- Lets a Disc check that its Copy is physical.
    ADD CONSTRAINT copies_release_kind UNIQUE (id, release_id, kind);

-- A Disc belongs to a physical Copy: its foreign key takes the Copy's kind
-- along, and that is always 'physical'.
ALTER TABLE discs
    ADD COLUMN copy_kind copy_kind NOT NULL DEFAULT 'physical'
        CHECK (copy_kind = 'physical'),
    DROP CONSTRAINT discs_copy,
    ADD CONSTRAINT discs_copy FOREIGN KEY (copy_id, release_id, copy_kind)
        REFERENCES copies (id, release_id, kind) ON DELETE CASCADE;

-- Browse filters Copies by kind, and Collection cards count Digital ones.
CREATE INDEX copies_digital ON copies (collection_id) WHERE kind = 'digital';
