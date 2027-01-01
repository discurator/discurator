-- Whether the Agent could rewrite, move and trash each file, as the last
-- Scan found (#1095): whether its user may change the entries of the file's
-- folder. NULL while not known: before a Scan, or from an Agent that
-- doesn't say.
ALTER TABLE scan_files ADD COLUMN writable boolean;
ALTER TABLE found_album_files ADD COLUMN writable boolean;
ALTER TABLE library_files ADD COLUMN writable boolean;

-- A library's Holdings with files the Agent can't write, counted on every
-- read of the library: few files, so a small index.
CREATE INDEX library_files_unwritable ON library_files (media_library_id, holding_id)
    WHERE writable = false AND holding_id IS NOT NULL;
