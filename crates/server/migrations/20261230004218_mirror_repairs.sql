-- Mirrors repair what a verify finds not as it should be (#1174, ADR 0021).

-- What the last verify read where a file isn't as its row says: a Mirror's
-- file is replaced only while it is still that one. NULL for a file that is
-- as the row says, or isn't there.
ALTER TABLE library_files
    ADD COLUMN found_size bigint,
    ADD COLUMN found_sha256 text,
    ADD COLUMN found_audio_sha256 text,
    ADD CONSTRAINT library_files_found CHECK (
        found_sha256 IS NULL OR (verification IN ('changed', 'audio_changed')) IS TRUE
    );

-- The few that aren't intact, which every comparison looks for.
CREATE INDEX library_files_not_intact ON library_files (media_library_id)
    WHERE verification <> 'intact';

-- Each file of a following library that was got again from its source, after
-- a verify found it wasn't as it should be.
CREATE TABLE following_repairs (
    id bigint PRIMARY KEY GENERATED ALWAYS AS IDENTITY,
    media_library_id bigint NOT NULL
        REFERENCES following_libraries ON DELETE CASCADE,
    -- Relative to the library's root.
    path text NOT NULL,
    holding_id bigint REFERENCES holdings ON DELETE SET NULL,
    found file_verification NOT NULL CHECK (found <> 'intact'),
    found_at timestamptz NOT NULL,
    -- The verify that found it; SET NULL if that job is ever deleted.
    found_by bigint REFERENCES jobs ON DELETE SET NULL,
    repaired_at timestamptz NOT NULL DEFAULT now(),
    -- The job that got it again.
    repaired_by bigint REFERENCES jobs ON DELETE SET NULL
);
CREATE INDEX following_repairs_latest ON following_repairs (media_library_id, id DESC);
CREATE INDEX following_repairs_holding ON following_repairs (holding_id)
    WHERE holding_id IS NOT NULL;
CREATE INDEX following_repairs_found_by ON following_repairs (found_by)
    WHERE found_by IS NOT NULL;
CREATE INDEX following_repairs_repaired_by ON following_repairs (repaired_by)
    WHERE repaired_by IS NOT NULL;
