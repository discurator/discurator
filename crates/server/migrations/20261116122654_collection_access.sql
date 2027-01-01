-- Per-Collection permissions (#83). Each Collection has a household level,
-- what every signed-in User may do with it, and per-User grants on top. A
-- User gets the higher of the two; the Collection's owner and Admins may do
-- everything (`access.rs`).

-- Declared from least to most, so `GREATEST` and `>=` compare them.
CREATE TYPE collection_access AS ENUM (
    -- Not seen at all: it, its Copies and their counts.
    'hidden',
    -- Seen, with its Copies, but not changed.
    'view',
    -- Seen and changed, and Copies added to it.
    'edit'
);

-- Every Collection so far was the household's to change, and stays so.
ALTER TABLE collections ADD COLUMN household_access collection_access NOT NULL DEFAULT 'edit';

-- A grant only adds to the household level, so `hidden` would mean nothing.
CREATE TABLE collection_grants (
    collection_id bigint NOT NULL REFERENCES collections ON DELETE CASCADE,
    user_id bigint NOT NULL REFERENCES users ON DELETE CASCADE,
    access collection_access NOT NULL CONSTRAINT collection_grants_access CHECK (access <> 'hidden'),
    PRIMARY KEY (collection_id, user_id)
);
CREATE INDEX collection_grants_user_id ON collection_grants (user_id);

-- What the User `viewer` may do with the Collection `collection`, `admin`
-- saying whether they are an Admin; NULL if there is no such Collection.
-- `access::Sharing::access` decides the same in Rust, for live events.
CREATE FUNCTION access_to_collection(collection bigint, viewer bigint, admin boolean)
RETURNS collection_access
LANGUAGE sql STABLE
AS $$
    SELECT CASE
        WHEN admin OR c.owner_id = viewer THEN 'edit'::collection_access
        ELSE GREATEST(
            c.household_access,
            (SELECT g.access FROM collection_grants g
             WHERE g.collection_id = c.id AND g.user_id = viewer)
        )
    END
    FROM collections c
    WHERE c.id = collection
$$;
