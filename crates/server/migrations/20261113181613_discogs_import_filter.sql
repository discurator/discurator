-- Which of a Discogs account's collection items its Collection is for
-- (#359): the import suggests only items of these formats (by name, from
-- `basic_information.formats`, compared ignoring case) in these folders.
-- Empty is any. Items that are Copies already stay linked whatever it says.
ALTER TABLE discogs_accounts
    ADD COLUMN import_formats text[] NOT NULL DEFAULT '{}',
    ADD COLUMN import_folder_ids bigint[] NOT NULL DEFAULT '{}',
    ADD COLUMN import_filter_revision bigint NOT NULL DEFAULT 1
        CHECK (import_filter_revision >= 1);

-- How many items the latest run left out because of the filter.
ALTER TABLE discogs_imports
    ADD COLUMN items_skipped integer NOT NULL DEFAULT 0 CHECK (items_skipped >= 0);
