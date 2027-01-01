-- Media libraries: trees of audio files on an Agent's machine, and the
-- Collections' default library for Rips (`media_libraries/`).

-- The roots the Agent allows Media libraries under, as its latest status
-- that said reported them (`allowed_library_roots` in its configuration).
-- NULL until it has said.
ALTER TABLE agents ADD COLUMN allowed_library_roots text[];

-- A tree of audio files under one root directory on one Agent's machine.
-- The Agent does the file work; the server keeps what the library is and
-- how it names things.
CREATE TABLE media_libraries (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name text NOT NULL CHECK (name <> ''),
    -- An Agent can't be deleted while it has a library: Holdings will be
    -- files on its machine.
    agent_id bigint NOT NULL REFERENCES agents ON DELETE RESTRICT,
    -- Absolute and normalised (`roots::normalise`). Roots on one Agent
    -- don't overlap: none is another, or inside another. The unique index
    -- catches the first; the server checks the second, holding the Agent's
    -- row locked.
    root_path text NOT NULL CHECK (root_path LIKE '/%'),
    -- How Releases' folders and files are named (`naming.rs`). An empty
    -- Medium pattern puts every Medium in the Release's folder.
    folder_pattern text NOT NULL CHECK (folder_pattern <> ''),
    medium_pattern text NOT NULL,
    track_pattern text NOT NULL CHECK (track_pattern <> ''),
    -- Variant preference lists (`text::Preferences`): which form of each
    -- name goes into paths, and which into tags.
    path_variants text[] NOT NULL DEFAULT '{}',
    tag_variants text[] NOT NULL DEFAULT '{}',
    -- Whether the front cover is embedded in each file's tags. Image
    -- sidecars are written either way.
    embed_front_cover boolean NOT NULL DEFAULT true,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX media_libraries_name ON media_libraries (lower(name));
CREATE UNIQUE INDEX media_libraries_root ON media_libraries (agent_id, root_path);

-- Where Rips of the Collection's Discs go unless the Rip says otherwise.
-- Without one, a Rip goes to the library the Drive last ripped to.
ALTER TABLE collections
    ADD COLUMN default_media_library_id bigint REFERENCES media_libraries ON DELETE SET NULL;
CREATE INDEX collections_default_media_library_id ON collections (default_media_library_id);
