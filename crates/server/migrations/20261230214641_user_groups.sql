-- User groups (#1334, ADR 0023): Users an Admin has put together, so that a
-- Grant on a Collection can name them all at once. They give access to
-- Collections and nothing else.
CREATE TABLE user_groups (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX user_groups_name ON user_groups (lower(name));

-- The members an Admin added by hand.
CREATE TABLE user_group_members (
    user_group_id bigint NOT NULL REFERENCES user_groups ON DELETE CASCADE,
    user_id bigint NOT NULL REFERENCES users ON DELETE CASCADE,
    PRIMARY KEY (user_group_id, user_id)
);
CREATE INDEX user_group_members_user_id ON user_group_members (user_id);

-- Grants for User groups, beside `collection_grants`, those for Users. Like
-- those they only add, so `hidden` would mean nothing. Deleting a User group
-- deletes its Grants itself, so that each Collection's history has it
-- (`user_groups::delete`); without that, the reference refuses it.
CREATE TABLE collection_user_group_grants (
    collection_id bigint NOT NULL REFERENCES collections ON DELETE CASCADE,
    user_group_id bigint NOT NULL REFERENCES user_groups,
    access collection_access NOT NULL
        CONSTRAINT collection_user_group_grants_access CHECK (access <> 'hidden'),
    PRIMARY KEY (collection_id, user_group_id)
);
CREATE INDEX collection_user_group_grants_user_group_id
    ON collection_user_group_grants (user_group_id);

-- What the User `viewer` may do with the Collection `collection`, `admin`
-- saying whether they are an Admin; NULL if there is no such Collection: the
-- highest of its household level, their own Grant and their User groups'
-- Grants. `access::Sharing::access` decides the same in Rust, for live
-- events; `tests/user_groups.rs` compares the two.
CREATE OR REPLACE FUNCTION access_to_collection(collection bigint, viewer bigint, admin boolean)
RETURNS collection_access
LANGUAGE sql STABLE
AS $$
    SELECT CASE
        WHEN admin OR c.owner_id = viewer THEN 'edit'::collection_access
        -- GREATEST passes over the NULL of someone without a Grant.
        ELSE GREATEST(
            c.household_access,
            (SELECT g.access FROM collection_grants g
             WHERE g.collection_id = c.id AND g.user_id = viewer),
            (SELECT max(g.access) FROM collection_user_group_grants g
             JOIN user_group_members m ON m.user_group_id = g.user_group_id
             WHERE g.collection_id = c.id AND m.user_id = viewer)
        )
    END
    FROM collections c
    WHERE c.id = collection
$$;

-- A Collection's history has its User groups' Grants too, each as a field of
-- its own (`user_group_grant:3`), like Users' (`grant:5`). A User group's
-- name isn't in it, since renaming one changes no Collection: the Tracker
-- keeps the name beside the field (`history::State::names`).
CREATE OR REPLACE FUNCTION history_collections(ids bigint[])
RETURNS TABLE (id bigint, revision bigint, label text, collection_ids bigint[], fields jsonb)
LANGUAGE sql STABLE AS $$
    SELECT c.id, c.revision, c.name, ARRAY[c.id],
           jsonb_build_object(
               'name', c.name,
               'owner_id', c.owner_id,
               'default_media_library_id', c.default_media_library_id,
               'household_access', c.household_access,
               'discogs_account', a.username,
               'import_filter', CASE WHEN a.collection_id IS NOT NULL THEN jsonb_build_object(
                   'formats', to_jsonb(a.import_formats),
                   'folder_ids', to_jsonb(a.import_folder_ids)
               ) END
           )
           || coalesce(
               (SELECT jsonb_object_agg('grant:' || g.user_id, g.access)
                FROM collection_grants g WHERE g.collection_id = c.id),
               '{}'::jsonb
           )
           || coalesce(
               (SELECT jsonb_object_agg('user_group_grant:' || g.user_group_id, g.access)
                FROM collection_user_group_grants g WHERE g.collection_id = c.id),
               '{}'::jsonb
           )
    FROM collections c
    LEFT JOIN discogs_accounts a ON a.collection_id = c.id
    WHERE c.id = ANY (ids)
$$;
