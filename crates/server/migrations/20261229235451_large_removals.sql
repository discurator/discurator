-- Following libraries wait for an Admin before a large removal, and say what
-- needs one (#1172, ADR 0021).

-- What an Admin said about Holdings the source has no longer.
CREATE TYPE removal_answer AS ENUM ('remove', 'keep');

ALTER TABLE holdings
    -- For a following library's Holding that its source has no longer; NULL
    -- until an Admin was asked, and again once the source has it.
    ADD COLUMN removal removal_answer;
ALTER TABLE removed_holdings
    -- As its Holding's was: 'keep' leaves the files where they are.
    ADD COLUMN removal removal_answer;

ALTER TABLE following_libraries
    -- The last answer to a pause, who gave it and when.
    ADD COLUMN answer removal_answer,
    ADD COLUMN answered_by bigint REFERENCES users ON DELETE SET NULL,
    ADD COLUMN answered_at timestamptz,
    ADD CONSTRAINT following_libraries_answered CHECK ((answer IS NULL) = (answered_at IS NULL));
CREATE INDEX following_libraries_answered_by ON following_libraries (answered_by)
    WHERE answered_by IS NOT NULL;

ALTER TABLE following_failures
    -- An Admin asked for the next try now. One that fails then changes
    -- neither `failures` nor when it is tried by itself.
    ADD COLUMN try_now boolean NOT NULL DEFAULT false,
    -- When it had failed 3 times.
    ADD COLUMN failing_since timestamptz;
UPDATE following_failures SET failing_since = failed_at WHERE failures >= 3;

-- What needs an Admin, from when it was first seen until it is solved.
CREATE TYPE following_problem AS ENUM ('large_removal', 'behind', 'failing_files');
CREATE TABLE following_problems (
    media_library_id bigint NOT NULL
        REFERENCES following_libraries (media_library_id) ON DELETE CASCADE,
    kind following_problem NOT NULL,
    since timestamptz NOT NULL,
    PRIMARY KEY (media_library_id, kind)
);

-- What following libraries have files of and their sources no longer have:
-- Holdings, and those already forgotten whose files are still at their
-- places. `removal` says what an Admin answered; NULL: they go, or wait for
-- one.
CREATE VIEW following_removals AS
SELECT h.media_library_id, h.id AS holding_id, NULL::bigint AS removed_holding_id,
       h.release_id, h.folder, h.number, h.removal
FROM holdings h
JOIN following_libraries f ON f.media_library_id = h.media_library_id
LEFT JOIN holdings s
       ON s.id = h.source_holding_id AND s.media_library_id = f.source_media_library_id
WHERE s.id IS NULL
  AND EXISTS (SELECT 1 FROM library_files l WHERE l.holding_id = h.id)
UNION ALL
SELECT r.media_library_id, NULL, r.id, r.release_id, r.folder, r.number, r.removal
FROM removed_holdings r
WHERE EXISTS (SELECT 1 FROM removed_holding_files l
              WHERE l.removed_holding_id = r.id AND l.trashed_file_id IS NULL);
