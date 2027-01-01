-- Discogs folders from Locations (#88): a linked Collection maps Locations,
-- each with the Locations under it, to its Discogs account's folders. When a
-- Copy's Location changes, the deepest mapped Location above it (or itself)
-- sets its Discogs folder, which its push then moves the item to.

CREATE TABLE discogs_folder_mappings (
    -- Unlinking the Collection, or linking it to another account, drops them.
    collection_id bigint NOT NULL REFERENCES discogs_accounts ON DELETE CASCADE,
    location_id bigint NOT NULL REFERENCES locations ON DELETE CASCADE,
    -- One of the account's folders (`discogs_folders`), kept by id: those
    -- are replaced whole on each refresh, which drops the mappings of a
    -- folder gone from the account (into `discogs_folder_mappings_dropped`).
    folder_id bigint NOT NULL CHECK (folder_id > 0),
    -- Its name when last seen, to say which folder a dropped mapping had.
    folder_name text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (collection_id, location_id)
);
CREATE INDEX discogs_folder_mappings_location_id ON discogs_folder_mappings (location_id);

-- Mappings a refresh dropped because their folder was gone from Discogs, so
-- the web app can say so until someone has seen it.
CREATE TABLE discogs_folder_mappings_dropped (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    collection_id bigint NOT NULL REFERENCES discogs_accounts ON DELETE CASCADE,
    -- The Location's path then, since it may change or go.
    location_path text[] NOT NULL,
    folder_name text NOT NULL,
    dropped_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX discogs_folder_mappings_dropped_collection_id
    ON discogs_folder_mappings_dropped (collection_id);

-- The mapping that applies to a Copy of the Collection `collection` in the
-- Location `location`: the deepest mapped Location from it up to the top,
-- and its folder. No row without one (or without a Location).
CREATE FUNCTION discogs_mapped_folder(collection bigint, location bigint)
RETURNS TABLE (location_id bigint, folder_id bigint)
LANGUAGE sql STABLE
AS $$
    WITH RECURSIVE up (id, depth) AS (
        SELECT location, 0 WHERE location IS NOT NULL
        UNION ALL
        SELECT l.parent_id, up.depth + 1
        FROM up JOIN locations l ON l.id = up.id
        WHERE l.parent_id IS NOT NULL
    )
    SELECT m.location_id, m.folder_id
    FROM up JOIN discogs_folder_mappings m ON m.location_id = up.id AND m.collection_id = collection
    ORDER BY up.depth
    LIMIT 1
$$;
