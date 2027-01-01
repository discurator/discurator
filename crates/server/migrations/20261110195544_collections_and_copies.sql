-- Collections, the Copies in them and the Discs in each Copy, with their
-- conditions.

-- The Discogs grading scale, from worst to best, so that min() is the worst
-- and comparisons read naturally ('VG' < 'NM'). Spelled as Discogs
-- abbreviates them.
CREATE TYPE condition AS ENUM ('P', 'F', 'G', 'G+', 'VG', 'VG+', 'NM', 'M');

-- A sleeve is graded on the same scale, or is one of the two non-grades
-- Discogs' Sleeve Condition field also offers: a generic sleeve (not the
-- one it was published in), or none at all. Only the grades are ordered.
CREATE TYPE sleeve_condition AS ENUM (
    'P', 'F', 'G', 'G+', 'VG', 'VG+', 'NM', 'M', 'Generic', 'No Cover'
);

-- A set of Copies owned by one User. A User may own several. The link to a
-- Discogs account's collection comes later (#40), in its own table or
-- columns.
CREATE TABLE collections (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    -- Users aren't deleted; if they ever are, their Collections must be
    -- handed over first.
    owner_id bigint NOT NULL REFERENCES users ON DELETE RESTRICT,
    name text NOT NULL CHECK (name <> ''),
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);
-- A User's Collections have different names, ignoring case. Two Users may
-- each have one called "CDs".
CREATE UNIQUE INDEX collections_name ON collections (owner_id, lower(name));

-- One physical copy of a Release that somebody owns, in one Collection.
-- Neither its Collection nor its Release can be deleted while it exists.
-- Its Release never changes: (id, release_id) is unique so that its Discs
-- can check they copy that Release's Media.
CREATE TABLE copies (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    collection_id bigint NOT NULL REFERENCES collections ON DELETE RESTRICT,
    release_id bigint NOT NULL REFERENCES releases ON DELETE RESTRICT,
    sleeve_condition sleeve_condition,
    -- Free text for now, such as 'Jewel case' or 'Digipak': Discogs' Sleeve
    -- Type is a field each account defines its own options for (#40).
    sleeve_type text CHECK (sleeve_type <> ''),
    notes text CHECK (notes <> ''),
    -- The Discogs collection folder it is filed in, by Discogs' id. What it
    -- means, and whether it moves the Copy on Discogs, is the Discogs sync's
    -- (#40, #41). Folder 0 is Discogs' "All", which nothing is filed in.
    discogs_folder_id bigint CHECK (discogs_folder_id > 0),
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT copies_release UNIQUE (id, release_id)
);
CREATE INDEX copies_collection_id ON copies (collection_id);
CREATE INDEX copies_release_id ON copies (release_id);

-- Lets a Disc reference a Medium together with its Release.
ALTER TABLE media ADD CONSTRAINT media_release UNIQUE (id, release_id);

-- One physical disc in a Copy, a copy of one Medium of the Copy's Release.
-- A Copy has exactly one Disc per Medium: they are created with the Copy,
-- and with every Medium added to its Release later. A Disc has no position
-- of its own; it is its Medium's. Rips (#52) will reference Discs by id.
CREATE TABLE discs (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    copy_id bigint NOT NULL,
    -- The Copy's Release, so the two foreign keys below can check that the
    -- Medium is one of it.
    release_id bigint NOT NULL,
    medium_id bigint NOT NULL,
    -- NULL when not graded.
    media_condition condition,
    CONSTRAINT discs_copy FOREIGN KEY (copy_id, release_id)
        REFERENCES copies (id, release_id) ON DELETE CASCADE,
    -- A Medium can't be deleted (nor its Release) while a Disc copies it.
    CONSTRAINT discs_medium FOREIGN KEY (medium_id, release_id)
        REFERENCES media (id, release_id) ON DELETE RESTRICT,
    CONSTRAINT discs_copy_medium UNIQUE (copy_id, medium_id)
);
CREATE INDEX discs_medium_id ON discs (medium_id);
