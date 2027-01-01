-- Pulling from Discogs (`discogs/sync.rs`): running a Collection's import
-- again, on a schedule or when asked, also brings changes made on Discogs
-- to the Copies that are its items, and records a conflict where both
-- sides changed a field since they last agreed.

-- What a field of a Copy is, on both sides.
CREATE TYPE discogs_sync_field AS ENUM (
    'folder', 'media_condition', 'sleeve_condition', 'sleeve_type', 'notes', 'item'
);

-- Each field of a Copy as it was when Discurator and the Copy's Discogs
-- item last agreed on it: what the Copy had and what the item had (in
-- Discurator's terms, as JSON: a condition's abbreviation, a folder's id,
-- text, or null for none). A side whose value is no longer the one here has
-- changed it since. Kept for one item of one account: a Copy that is
-- another item now (it moved, or was added again) has none.
CREATE TABLE discogs_sync_bases (
    copy_id bigint NOT NULL REFERENCES copies ON DELETE CASCADE,
    field discogs_sync_field NOT NULL CHECK (field <> 'item'),
    discogs_user_id bigint NOT NULL,
    instance_id bigint NOT NULL,
    local jsonb NOT NULL,
    discogs jsonb NOT NULL,
    synced_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (copy_id, field)
);

-- A field changed on both sides since they last agreed, to differing
-- values, waiting for a User to keep Discurator's or take Discogs'.
-- Neither is written over meanwhile. `item` is an item no longer in the
-- account's collection, its Copy still here.
CREATE TABLE discogs_conflicts (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    -- Goes with the link.
    collection_id bigint NOT NULL
        REFERENCES discogs_accounts (collection_id) ON DELETE CASCADE,
    copy_id bigint NOT NULL REFERENCES copies ON DELETE CASCADE,
    field discogs_sync_field NOT NULL,
    instance_id bigint NOT NULL,
    -- The values as last seen, as in `discogs_sync_bases`.
    local jsonb NOT NULL,
    discogs jsonb NOT NULL,
    found_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT discogs_conflicts_field UNIQUE (copy_id, field)
);
CREATE INDEX discogs_conflicts_collection_id ON discogs_conflicts (collection_id);

-- What the latest run did to the Copies and suggestions.
ALTER TABLE discogs_imports
    ADD COLUMN copies_updated integer NOT NULL DEFAULT 0 CHECK (copies_updated >= 0),
    ADD COLUMN conflicts_found integer NOT NULL DEFAULT 0 CHECK (conflicts_found >= 0),
    ADD COLUMN items_suggested integer NOT NULL DEFAULT 0 CHECK (items_suggested >= 0);
