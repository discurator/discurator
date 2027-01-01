-- A Release's Genres (#858, ADR 0020): an ordered list, MusicBrainz's by
-- votes, or Discogs' genres followed by its styles. Each Release's one
-- `genre` becomes a one-entry list. Nothing is filled from Snapshots: a
-- Release gets the rest from a Pull (or a Fill-in pull, #869), when someone
-- asks.

ALTER TABLE releases ADD COLUMN genres text[] NOT NULL DEFAULT '{}'
    CHECK (array_position(genres, NULL) IS NULL AND array_position(genres, '') IS NULL);
UPDATE releases SET genres = ARRAY[genre] WHERE genre IS NOT NULL;
ALTER TABLE releases DROP COLUMN genre;

-- A Pull of the whole list.
ALTER TYPE release_field ADD VALUE 'genres' AFTER 'genre';

-- What a Release is, for its history (ADR 0012): its Genres as one field,
-- a list compared whole. Changes recorded before have `genre`, which an
-- undo puts back as the first entry (`history/undo.rs`).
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
               'genres', to_jsonb(r.genres),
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

