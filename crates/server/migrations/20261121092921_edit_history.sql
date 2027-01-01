-- The edit history (ADR 0012, #540): a Change for every new revision of a
-- Release, Artist, Copy, Collection, Location or Media library, grouped into
-- Change sets, one per request or system run. Nothing is back-filled: the
-- objects there are now start with an empty history.

-- What a Change is about.
CREATE TYPE history_object AS ENUM (
    'release', 'artist', 'copy', 'collection', 'location', 'media_library'
);

-- How a Change set's request came: the web app (a session), a personal API
-- token, MCP (a token and its tool), or the server itself (a system run with
-- no request, such as the Discogs pull it schedules).
CREATE TYPE change_via AS ENUM ('web', 'token', 'mcp', 'system');

-- The system run that made a Change set, when one did.
CREATE TYPE system_run AS ENUM (
    'pull', 'discogs_pull', 'discogs_push', 'confirm', 'merge', 'suggested_copies', 'rip'
);

CREATE TYPE change_action AS ENUM ('created', 'changed', 'deleted');

CREATE TABLE change_sets (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    -- Chosen by the server for the request or run, so that each of its
    -- transactions adds to the same set (`history::Author`).
    key uuid NOT NULL UNIQUE,
    made_at timestamptz NOT NULL DEFAULT now(),
    -- Who, with their name as it was. `NULL` once the User is removed, or
    -- for a system run nobody started.
    user_id bigint REFERENCES users (id) ON DELETE SET NULL,
    user_name text,
    via change_via NOT NULL,
    -- The token, by its id and its name as it was: revoking a token deletes
    -- its row, so there's no key to it.
    token_id bigint,
    token_name text,
    -- The MCP tool, for `mcp`.
    tool text,
    run system_run,
    -- The Change set this one undoes.
    undoes bigint REFERENCES change_sets (id),
    CONSTRAINT change_sets_token CHECK ((via IN ('token', 'mcp')) = (token_id IS NOT NULL)),
    CONSTRAINT change_sets_tool CHECK (via = 'mcp' OR tool IS NULL)
);

CREATE INDEX change_sets_made_at ON change_sets (made_at DESC, id DESC);
CREATE INDEX change_sets_user ON change_sets (user_id, id DESC);
CREATE INDEX change_sets_token ON change_sets (token_id, id DESC) WHERE token_id IS NOT NULL;
CREATE INDEX change_sets_undoes ON change_sets (undoes) WHERE undoes IS NOT NULL;

CREATE TABLE changes (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    change_set_id bigint NOT NULL REFERENCES change_sets (id),
    object history_object NOT NULL,
    object_id bigint NOT NULL,
    action change_action NOT NULL,
    -- The revision it made; a deletion's is the last one.
    revision bigint NOT NULL,
    -- The object's name or title as it was, for lists.
    label text NOT NULL,
    -- The Collections whose access decides who sees it (a Copy's, before
    -- and after a move; a Collection's own); empty for what every User
    -- sees.
    collection_ids bigint[] NOT NULL DEFAULT '{}',
    -- `{field: {"old": …, "new": …}}`: every field for a creation (old
    -- null) and a deletion (new null).
    fields jsonb NOT NULL
);

CREATE INDEX changes_object ON changes (object, object_id, id DESC);
CREATE INDEX changes_change_set ON changes (change_set_id);

-- What an object is now, as the history records it: one jsonb object of
-- its fields, with the revision and what decides who sees it. Each
-- function takes the ids to read and answers a row for each that exists.
-- A Change is the difference between two of these.

-- A Text as its input takes it: the Original and the Variants, by tag.
CREATE FUNCTION history_text(text_id bigint) RETURNS jsonb
LANGUAGE sql STABLE AS $$
    SELECT jsonb_build_object(
        'original', t.original,
        'variants', coalesce(
            (SELECT jsonb_agg(jsonb_build_object('tag', v.tag, 'value', v.value) ORDER BY v.tag)
             FROM text_variants v WHERE v.text_id = t.id),
            '[]'::jsonb
        )
    )
    FROM texts t WHERE t.id = text_id
$$;

-- An Artist credit as its input takes it; `NULL` for none.
CREATE FUNCTION history_credit(credit_id bigint) RETURNS jsonb
LANGUAGE sql STABLE AS $$
    SELECT CASE WHEN credit_id IS NOT NULL THEN jsonb_build_object(
        'entries', coalesce(
            (SELECT jsonb_agg(jsonb_build_object(
                        'artist_id', e.artist_id,
                        'credited_name', history_text(e.credited_name_id),
                        'join_phrase', e.join_phrase
                    ) ORDER BY e.position)
             FROM artist_credit_entries e WHERE e.credit_id = history_credit.credit_id),
            '[]'::jsonb
        )
    ) END
$$;

CREATE FUNCTION history_releases(ids bigint[])
RETURNS TABLE (id bigint, revision bigint, label text, collection_ids bigint[], fields jsonb)
LANGUAGE sql STABLE AS $$
    SELECT r.id, r.revision, t.original, '{}'::bigint[],
           jsonb_build_object(
               'title', history_text(r.title_id),
               'artist_credit', history_credit(r.artist_credit_id),
               'date', r.date,
               'label', r.label,
               'catalogue_number', r.catalogue_number,
               'barcode', r.barcode,
               'country', r.country,
               'genre', r.genre,
               'release_type', r.release_type,
               'notes', r.notes,
               'musicbrainz_id', r.musicbrainz_id,
               'discogs_id', r.discogs_id
           )
           || coalesce(
               (SELECT jsonb_object_agg('medium:' || m.id, jsonb_build_object(
                           'position', m.position,
                           'title', history_text(m.title_id),
                           'format', m.format,
                           'disc_ids', coalesce(
                               (SELECT jsonb_agg(d.disc_id ORDER BY d.disc_id)
                                FROM medium_disc_ids d WHERE d.medium_id = m.id),
                               '[]'::jsonb
                           )
                       ))
                FROM media m WHERE m.release_id = r.id),
               '{}'::jsonb
           )
           || coalesce(
               (SELECT jsonb_object_agg('track:' || k.id, jsonb_build_object(
                           'medium_id', k.medium_id,
                           'position', k.position,
                           'number', k.number,
                           'title', history_text(k.title_id),
                           'artist_credit', history_credit(k.artist_credit_id),
                           'length_ms', k.length_ms
                       ))
                FROM tracks k JOIN media m ON m.id = k.medium_id WHERE m.release_id = r.id),
               '{}'::jsonb
           )
    FROM releases r JOIN texts t ON t.id = r.title_id
    WHERE r.id = ANY (ids)
$$;

CREATE FUNCTION history_artists(ids bigint[])
RETURNS TABLE (id bigint, revision bigint, label text, collection_ids bigint[], fields jsonb)
LANGUAGE sql STABLE AS $$
    SELECT a.id, a.revision, t.original, '{}'::bigint[],
           jsonb_build_object(
               'name', history_text(a.name_id),
               'sort_name', a.sort_name,
               'musicbrainz_id', a.musicbrainz_id,
               'discogs_id', a.discogs_id
           )
    FROM artists a JOIN texts t ON t.id = a.name_id
    WHERE a.id = ANY (ids)
$$;

-- A Copy's Discs are its graded ones, by the Medium each copies (as its
-- `PUT` takes them): one is ungraded until graded, as when a Medium added
-- to the Release gives every Copy a Disc of it. Its Discogs item
-- (`discogs_instance_id`) isn't an edit: pushing to Discogs sets it. Its
-- Photos are by id, with their captions; their order isn't kept.
CREATE FUNCTION history_copies(ids bigint[])
RETURNS TABLE (id bigint, revision bigint, label text, collection_ids bigint[], fields jsonb)
LANGUAGE sql STABLE AS $$
    SELECT c.id, c.revision, t.original, ARRAY[c.collection_id],
           jsonb_build_object(
               'kind', c.kind,
               'collection_id', c.collection_id,
               'release_id', c.release_id,
               'location_id', c.location_id,
               'sleeve_condition', c.sleeve_condition,
               'sleeve_type', c.sleeve_type,
               'notes', c.notes,
               'discogs_folder_id', c.discogs_folder_id
           )
           || coalesce(
               (SELECT jsonb_object_agg('disc:' || d.medium_id, d.media_condition)
                FROM discs d WHERE d.copy_id = c.id AND d.media_condition IS NOT NULL),
               '{}'::jsonb
           )
           || coalesce(
               (SELECT jsonb_object_agg('photo:' || i.id, jsonb_build_object('caption', i.caption))
                FROM copy_images i WHERE i.copy_id = c.id),
               '{}'::jsonb
           )
    FROM copies c
    JOIN releases r ON r.id = c.release_id
    JOIN texts t ON t.id = r.title_id
    WHERE c.id = ANY (ids)
$$;

CREATE FUNCTION history_collections(ids bigint[])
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
    FROM collections c
    LEFT JOIN discogs_accounts a ON a.collection_id = c.id
    WHERE c.id = ANY (ids)
$$;

CREATE FUNCTION history_locations(ids bigint[])
RETURNS TABLE (id bigint, revision bigint, label text, collection_ids bigint[], fields jsonb)
LANGUAGE sql STABLE AS $$
    SELECT l.id, l.revision, l.name, '{}'::bigint[],
           jsonb_build_object('name', l.name, 'parent_id', l.parent_id, 'notes', l.notes)
    FROM locations l
    WHERE l.id = ANY (ids)
$$;

CREATE FUNCTION history_media_libraries(ids bigint[])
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
               'excluded_paths', to_jsonb(m.excluded_paths)
           )
    FROM media_libraries m
    WHERE m.id = ANY (ids)
$$;

CREATE FUNCTION history_states(object history_object, ids bigint[])
RETURNS TABLE (id bigint, revision bigint, label text, collection_ids bigint[], fields jsonb)
LANGUAGE plpgsql STABLE AS $$
BEGIN
    CASE object
        WHEN 'release' THEN RETURN QUERY SELECT * FROM history_releases(ids);
        WHEN 'artist' THEN RETURN QUERY SELECT * FROM history_artists(ids);
        WHEN 'copy' THEN RETURN QUERY SELECT * FROM history_copies(ids);
        WHEN 'collection' THEN RETURN QUERY SELECT * FROM history_collections(ids);
        WHEN 'location' THEN RETURN QUERY SELECT * FROM history_locations(ids);
        WHEN 'media_library' THEN RETURN QUERY SELECT * FROM history_media_libraries(ids);
    END CASE;
END
$$;
