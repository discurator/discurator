-- The first import of a Collection from its Discogs account
-- (`discogs/import.rs`): each collection item becomes a suggested Copy,
-- which a User accepts as a Copy or dismisses.

-- The Discogs collection item a Copy is: Discogs' id for this one copy in
-- the account's collection (its "instance"), so two Copies of one Release
-- are never confused. Discogs numbers items across every account, so it is
-- unique on its own.
ALTER TABLE copies
    ADD COLUMN discogs_instance_id bigint
        CONSTRAINT copies_discogs_instance_id_positive CHECK (discogs_instance_id > 0);
CREATE UNIQUE INDEX copies_discogs_instance_id ON copies (discogs_instance_id);

CREATE TYPE discogs_import_state AS ENUM ('running', 'finished', 'failed', 'interrupted');

-- A Collection's import, the latest run of it. Running it again starts a
-- new run on the same row, carrying on from what the last one kept.
CREATE TABLE discogs_imports (
    -- Goes with the link.
    collection_id bigint PRIMARY KEY
        REFERENCES discogs_accounts (collection_id) ON DELETE CASCADE,
    -- The account it reads, so a run overtaken by a relink to another
    -- account stops.
    discogs_user_id bigint NOT NULL,
    state discogs_import_state NOT NULL,
    -- The Location new suggested Copies get, if any.
    location_id bigint REFERENCES locations ON DELETE SET NULL,
    started_at timestamptz NOT NULL DEFAULT now(),
    finished_at timestamptz,
    -- How many items Discogs says the collection has, once it has said.
    items_total integer CHECK (items_total >= 0),
    items_listed integer NOT NULL DEFAULT 0 CHECK (items_listed >= 0),
    -- The Discogs releases no Release is linked to, to fetch, and how many
    -- of them have been.
    releases_total integer NOT NULL DEFAULT 0 CHECK (releases_total >= 0),
    releases_fetched integer NOT NULL DEFAULT 0 CHECK (releases_fetched >= 0),
    -- Why a failed or interrupted run stopped, for people.
    error text
);
CREATE INDEX discogs_imports_location_id ON discogs_imports (location_id);

-- A Discogs collection item that isn't a Copy yet. Accepting it makes the
-- Copy (with the item's instance id) and deletes this row; dismissing it
-- keeps the row, so running the import again doesn't suggest it again.
CREATE TABLE suggested_copies (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    -- Goes with the link: suggestions are the account's items.
    collection_id bigint NOT NULL
        REFERENCES discogs_accounts (collection_id) ON DELETE CASCADE,
    discogs_instance_id bigint NOT NULL CHECK (discogs_instance_id > 0),
    discogs_release_id bigint NOT NULL CHECK (discogs_release_id > 0),
    discogs_folder_id bigint CHECK (discogs_folder_id > 0),
    -- When it was added to the Discogs collection.
    date_added timestamptz,
    -- The item's `basic_information` as Discogs listed it: title, artists,
    -- labels, formats, thumbnail.
    listing jsonb NOT NULL,
    -- What the Copy will get, mapped through the account's fields.
    media_condition condition,
    sleeve_condition sleeve_condition,
    sleeve_type text,
    notes text,
    -- The item's values that didn't map, as `[{field, value, message}]`.
    problems jsonb NOT NULL DEFAULT '[]',
    -- The Discogs release as fetched, when no Release was linked to it,
    -- to create the Release from on accepting; with what of it didn't map.
    release_document jsonb,
    release_warnings text[] NOT NULL DEFAULT '{}',
    -- Why it couldn't be fetched, for people.
    release_error text,
    -- SET NULL: deleting a Location only counts its Copies.
    location_id bigint REFERENCES locations ON DELETE SET NULL,
    dismissed boolean NOT NULL DEFAULT false,
    -- When an import last found it on Discogs; an item a complete run
    -- didn't find is gone from the collection, and its suggestion with it.
    listed_at timestamptz NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT suggested_copies_instance UNIQUE (discogs_instance_id)
);
CREATE INDEX suggested_copies_collection_id ON suggested_copies (collection_id);
CREATE INDEX suggested_copies_discogs_release_id ON suggested_copies (discogs_release_id);
CREATE INDEX suggested_copies_location_id ON suggested_copies (location_id);
