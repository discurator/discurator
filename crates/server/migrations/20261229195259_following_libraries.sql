-- Media libraries that follow another, their source library (#1170, ADR
-- 0021): what each follows, how it stands, which source Holding each of its
-- Holdings is of, and the Holdings it still keeps files of though the source
-- has them no longer.

CREATE TYPE following_kind AS ENUM ('mirror', 'transcoded');
CREATE TYPE following_pause AS ENUM ('large_removal');

CREATE TABLE following_libraries (
    -- CASCADE: deleting a following library forgets it, and leaves its files.
    media_library_id bigint PRIMARY KEY REFERENCES media_libraries ON DELETE CASCADE,
    -- This and the source are fixed when it starts following.
    kind following_kind NOT NULL,
    -- RESTRICT: a library can't be deleted while others follow it.
    source_media_library_id bigint NOT NULL,
    -- Why it waits for an Admin, and since when.
    paused following_pause,
    paused_at timestamptz,
    -- What it lacked when it was last compared with its source: Holdings
    -- that aren't as the source's, the files to do something about, and the
    -- bytes of those to bring.
    behind_holdings bigint NOT NULL DEFAULT 0 CHECK (behind_holdings >= 0),
    behind_files bigint NOT NULL DEFAULT 0 CHECK (behind_files >= 0),
    behind_bytes bigint NOT NULL DEFAULT 0 CHECK (behind_bytes >= 0),
    -- Since when it has been behind without once being in step.
    behind_since timestamptz,
    in_step_at timestamptz,
    created_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT following_libraries_source FOREIGN KEY (source_media_library_id)
        REFERENCES media_libraries ON DELETE RESTRICT,
    CONSTRAINT following_libraries_not_itself CHECK (source_media_library_id <> media_library_id),
    CONSTRAINT following_libraries_paused CHECK ((paused IS NULL) = (paused_at IS NULL)),
    CONSTRAINT following_libraries_behind CHECK ((behind_holdings = 0) = (behind_since IS NULL))
);
CREATE INDEX following_libraries_source_id ON following_libraries (source_media_library_id);

ALTER TABLE holdings
    -- The source library's Holding that a following library's is of. SET
    -- NULL: the source has it no longer, and its files are still to go.
    ADD COLUMN source_holding_id bigint
        CONSTRAINT holdings_source_holding REFERENCES holdings ON DELETE SET NULL;
CREATE UNIQUE INDEX holdings_source_holding_id ON holdings (source_holding_id, media_library_id)
    WHERE source_holding_id IS NOT NULL;

-- The Holdings that count as their Releases' files. A following library's
-- are the same files again, so everything that asks what a Release has, and
-- everything the server changes by itself when a Release changes, reads
-- this; only what is about one library reads `holdings`.
CREATE VIEW ordinary_holdings AS
SELECT h.id, h.release_id, h.media_library_id, h.number, h.folder, h.newer_rip_id,
       h.created_at, h.updated_at
FROM holdings h
WHERE NOT EXISTS (SELECT 1 FROM following_libraries f
                  WHERE f.media_library_id = h.media_library_id);

-- Holdings a following library no longer has, whose files are still on its
-- disk: waiting to go to its trash, or in it.
CREATE TABLE removed_holdings (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    media_library_id bigint NOT NULL REFERENCES media_libraries ON DELETE CASCADE,
    -- No foreign key: the Release may be deleted, and undoing that makes it
    -- again with its id.
    release_id bigint NOT NULL,
    -- Its title then, in Original script.
    release_title text NOT NULL,
    folder text NOT NULL,
    number integer NOT NULL CHECK (number >= 1),
    removed_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX removed_holdings_library ON removed_holdings (media_library_id, removed_at);

-- Each file as its `library_files` row said it was.
CREATE TABLE removed_holding_files (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    removed_holding_id bigint NOT NULL REFERENCES removed_holdings ON DELETE CASCADE,
    -- Relative to the library's root: where it was.
    path text NOT NULL CHECK (path <> '' AND path NOT LIKE '/%'),
    kind library_file_kind NOT NULL,
    -- No foreign keys, as for the Release.
    track_id bigint,
    rip_id bigint,
    size bigint NOT NULL CHECK (size >= 0),
    sha256 text NOT NULL CHECK (sha256 ~ '^[0-9a-f]{64}$'),
    audio_sha256 text CHECK (audio_sha256 ~ '^[0-9a-f]{64}$'),
    audio_format text,
    embedded_cover text,
    tags_sha256 text,
    -- Where it is in the trash; NULL while it is still at `path`. CASCADE:
    -- it is gone once the trash is emptied of it.
    trashed_file_id bigint REFERENCES trashed_files ON DELETE CASCADE
);
CREATE INDEX removed_holding_files_holding ON removed_holding_files (removed_holding_id);
CREATE INDEX removed_holding_files_trashed ON removed_holding_files (trashed_file_id)
    WHERE trashed_file_id IS NOT NULL;

-- What a library follows joins its fields in the edit history (ADR 0012).
CREATE OR REPLACE FUNCTION history_media_libraries(ids bigint[])
RETURNS TABLE (id bigint, revision bigint, label text, collection_ids bigint[], fields jsonb)
LANGUAGE sql STABLE AS $$
    SELECT m.id, m.revision, m.name, '{}'::bigint[],
           jsonb_build_object(
               'name', m.name,
               'agent_id', m.agent_id,
               'root_path', m.root_path,
               'folder_pattern', m.folder_pattern,
               'medium_pattern', m.medium_pattern,
               'track_pattern', m.track_pattern,
               'path_variants', to_jsonb(m.path_variants),
               'tag_variants', to_jsonb(m.tag_variants),
               'embed_front_cover', m.embed_front_cover,
               'write_cover_sidecar', m.write_cover_sidecar,
               'trash_retention_days', m.trash_retention_days,
               'excluded_paths', to_jsonb(m.excluded_paths),
               'scan_schedule', m.scan_schedule,
               'verify_schedule', m.verify_schedule,
               'follows', (SELECT jsonb_build_object(
                                      'kind', f.kind,
                                      'source_media_library_id', f.source_media_library_id)
                           FROM following_libraries f WHERE f.media_library_id = m.id)
           )
    FROM media_libraries m
    WHERE m.id = ANY (ids)
$$;
