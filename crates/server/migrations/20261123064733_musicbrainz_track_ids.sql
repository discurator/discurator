-- MusicBrainz's IDs for a Release's release group and for each Track's
-- recording and track (#509), which taggers write as
-- MUSICBRAINZ_RELEASEGROUPID, MUSICBRAINZ_TRACKID (the recording) and
-- MUSICBRAINZ_RELEASETRACKID. Set only from MusicBrainz: when a Release is
-- made from it, on a Pull, and here, from what is already stored.
-- (Written to run again over a migrated database, as its test does.)
ALTER TABLE releases ADD COLUMN IF NOT EXISTS musicbrainz_release_group_id uuid;
ALTER TABLE tracks
    ADD COLUMN IF NOT EXISTS musicbrainz_recording_id uuid,
    ADD COLUMN IF NOT EXISTS musicbrainz_track_id uuid;

-- A UUID, or NULL for anything else a document has there.
CREATE OR REPLACE FUNCTION pg_temp.uuid_or_null(value text) RETURNS uuid
LANGUAGE sql IMMUTABLE AS $$
    SELECT CASE
        WHEN value ~* '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
            THEN value::uuid
    END
$$;

-- Each linked Release's newest Snapshot of the MusicBrainz release it is
-- linked to. Nothing is asked of MusicBrainz.
CREATE TEMPORARY TABLE newest_musicbrainz ON COMMIT DROP AS
SELECT DISTINCT ON (r.id) r.id AS release_id, s.payload
FROM releases r
JOIN source_snapshots s ON s.release_id = r.id
    AND s.source = 'musicbrainz' AND s.external_id = r.musicbrainz_id::text
ORDER BY r.id, s.fetched_at DESC, s.id DESC;

UPDATE releases r
SET musicbrainz_release_group_id = pg_temp.uuid_or_null(n.payload->'release-group'->>'id')
FROM newest_musicbrainz n
WHERE n.release_id = r.id;

-- The Snapshot's media in order, as its mapping sorts them (by position,
-- those without one first, then as listed), each with how many tracks it
-- has; and their tracks in order likewise, with their IDs.
CREATE TEMPORARY TABLE snapshot_media ON COMMIT DROP AS
SELECT n.release_id,
       row_number() OVER (
           PARTITION BY n.release_id
           ORDER BY CASE jsonb_typeof(m.medium->'position')
                   WHEN 'number' THEN (m.medium->>'position')::numeric
               END NULLS FIRST,
               m.ord
       ) AS position,
       CASE jsonb_typeof(m.medium->'tracks') WHEN 'array' THEN m.medium->'tracks'
           ELSE '[]'::jsonb END AS tracks
FROM newest_musicbrainz n
CROSS JOIN LATERAL jsonb_array_elements(
    CASE jsonb_typeof(n.payload->'media') WHEN 'array' THEN n.payload->'media'
        ELSE '[]'::jsonb END
) WITH ORDINALITY m(medium, ord);

CREATE TEMPORARY TABLE snapshot_tracks ON COMMIT DROP AS
SELECT sm.release_id, sm.position AS medium_position,
       row_number() OVER (
           PARTITION BY sm.release_id, sm.position
           ORDER BY CASE jsonb_typeof(t.track->'position')
                   WHEN 'number' THEN (t.track->>'position')::numeric
               END NULLS FIRST,
               t.ord
       ) AS position,
       pg_temp.uuid_or_null(t.track->'recording'->>'id') AS recording_id,
       pg_temp.uuid_or_null(t.track->>'id') AS track_id
FROM snapshot_media sm
CROSS JOIN LATERAL jsonb_array_elements(sm.tracks) WITH ORDINALITY t(track, ord);

-- A Release's Tracks take their IDs only where the Snapshot lines up with
-- it: as many media, and each as many tracks as the Release's Medium at
-- its position. The others get theirs on their next Pull.
CREATE TEMPORARY TABLE lined_up ON COMMIT DROP AS
SELECT n.release_id
FROM newest_musicbrainz n
WHERE (SELECT count(*) FROM snapshot_media sm WHERE sm.release_id = n.release_id)
    = (SELECT count(*) FROM media m WHERE m.release_id = n.release_id)
  AND NOT EXISTS (
      SELECT FROM media m
      LEFT JOIN snapshot_media sm ON sm.release_id = m.release_id AND sm.position = m.position
      WHERE m.release_id = n.release_id
        AND (sm.position IS NULL
             OR jsonb_array_length(sm.tracks)
                <> (SELECT count(*) FROM tracks t WHERE t.medium_id = m.id))
  );

UPDATE tracks t
SET musicbrainz_recording_id = st.recording_id,
    musicbrainz_track_id = st.track_id
FROM media m, snapshot_tracks st
WHERE m.id = t.medium_id
  AND st.release_id = m.release_id
  AND st.medium_position = m.position
  AND st.position = t.position
  AND m.release_id IN (SELECT release_id FROM lined_up);

-- What a Release is, for its history (ADR 0012), with the IDs: Changes
-- record them like its other fields.
CREATE OR REPLACE FUNCTION history_releases(ids bigint[])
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
