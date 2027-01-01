-- A Release's Labels (#857, ADR 0020): every label and catalogue number,
-- as an ordered list of entries, each a label and a catalogue number,
-- either of which may be empty. The first is the main label.
--
-- Each Release's one `label` and `catalogue_number` become its first
-- entry. Nothing is filled from Snapshots: a Release gets its other Labels
-- from a Pull (or a Fill-in pull, #869), when someone asks.

CREATE TABLE release_labels (
    release_id bigint NOT NULL REFERENCES releases ON DELETE CASCADE,
    -- 1 to n with no gaps; the first is the main label.
    position smallint NOT NULL CHECK (position >= 1),
    label text CHECK (label <> ''),
    catalogue_number text CHECK (catalogue_number <> ''),
    -- What listing and matching compare: letters and digits, folded.
    catalogue_number_code text GENERATED ALWAYS AS (search_code(catalogue_number)) STORED,
    PRIMARY KEY (release_id, position),
    CHECK (label IS NOT NULL OR catalogue_number IS NOT NULL)
);

-- `q` and the catalogue-number filter, as `releases_catalogue_number_code_trgm` was.
CREATE INDEX release_labels_catalogue_number_code_trgm ON release_labels
    USING gin (catalogue_number_code gin_trgm_ops);
-- The label filter, ignoring case.
CREATE INDEX release_labels_label ON release_labels (lower(label));

INSERT INTO release_labels (release_id, position, label, catalogue_number)
SELECT id, 1, label, catalogue_number
FROM releases
WHERE label IS NOT NULL OR catalogue_number IS NOT NULL;

DROP INDEX releases_catalogue_number_code_trgm;
ALTER TABLE releases
    DROP COLUMN catalogue_number_code,
    DROP COLUMN label,
    DROP COLUMN catalogue_number;

-- A Pull of the whole list.
ALTER TYPE release_field ADD VALUE 'labels' AFTER 'catalogue_number';

-- What a Release is, for its history (ADR 0012): its Labels as one field,
-- a list compared whole, as the input takes it. Changes recorded before
-- have `label` and `catalogue_number`, which an undo puts back onto the
-- first entry (`history/undo.rs`).
CREATE OR REPLACE FUNCTION history_releases(ids bigint[])
RETURNS TABLE (id bigint, revision bigint, label text, collection_ids bigint[], fields jsonb)
LANGUAGE sql STABLE AS $$
    SELECT r.id, r.revision, t.original, '{}'::bigint[],
           jsonb_build_object(
               'title', history_text(r.title_id),
               'artist_credit', history_credit(r.artist_credit_id),
               'date', r.date,
               'labels', coalesce(
                   (SELECT jsonb_agg(jsonb_build_object(
                               'label', l.label,
                               'catalogue_number', l.catalogue_number
                           ) ORDER BY l.position)
                    FROM release_labels l WHERE l.release_id = r.id),
                   '[]'::jsonb
               ),
               'barcode', r.barcode,
               'country', r.country,
               'genre', r.genre,
               'release_type', r.release_type,
               'notes', r.notes,
               'musicbrainz_id', r.musicbrainz_id,
               'musicbrainz_release_group_id', r.musicbrainz_release_group_id,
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
                           'length_ms', k.length_ms,
                           'musicbrainz_recording_id', k.musicbrainz_recording_id,
                           'musicbrainz_track_id', k.musicbrainz_track_id
                       ))
                FROM tracks k JOIN media m ON m.id = k.medium_id WHERE m.release_id = r.id),
               '{}'::jsonb
           )
    FROM releases r JOIN texts t ON t.id = r.title_id
    WHERE r.id = ANY (ids)
$$;

