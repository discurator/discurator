-- A Track's ISRCs (#861, ADR 0020): its recording's, from MusicBrainz, which
-- now asks for them (`inc=isrcs`). A recording can have several. Each is 12
-- letters and digits, upper-cased, without hyphens. Nothing is filled in:
-- the Snapshots kept so far have none, so a Release gets them from a fresh
-- fetch and a Pull (or a Fill-in pull's re-fetch, #869).

ALTER TABLE tracks ADD COLUMN isrcs text[] NOT NULL DEFAULT '{}'
    CHECK (array_position(isrcs, NULL) IS NULL
        AND array_to_string(isrcs, ',') ~ '^([A-Z]{2}[A-Z0-9]{3}[0-9]{7}(,|$))*$');

ALTER TYPE release_field ADD VALUE 'isrcs' AFTER 'tracklist_variants';

-- What a Release is, for its history (ADR 0012): each Track with its ISRCs.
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
               'packaging', r.packaging,
               'comes_with', to_jsonb(r.comes_with),
               'status', r.status,
               'original_date', r.original_date,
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
                           'musicbrainz_track_id', k.musicbrainz_track_id,
                           'isrcs', to_jsonb(k.isrcs)
                       ))
                FROM tracks k JOIN media m ON m.id = k.medium_id WHERE m.release_id = r.id),
               '{}'::jsonb
           )
    FROM releases r JOIN texts t ON t.id = r.title_id
    WHERE r.id = ANY (ids)
$$;

