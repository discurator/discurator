-- What a Release was published in and with, its release status and its
-- Original date (#859, ADR 0020). Every new field starts empty: nothing is
-- filled from Snapshots, which would be a pull nobody chose. A Pull (or a
-- Fill-in pull, #869) fills them when someone asks.

CREATE TYPE release_packaging AS ENUM (
    'jewel_case', 'slim_jewel_case', 'super_jewel_box', 'digipak', 'digifile',
    'digibook', 'book', 'box', 'cardboard_sleeve', 'gatefold_cover',
    'plastic_sleeve', 'other', 'none'
);
-- What a Release comes with on top of its Packaging; a Copy's Missing parts
-- are drawn from the same (#864).
CREATE TYPE release_part AS ENUM ('obi', 'slipcase');
CREATE TYPE release_status AS ENUM (
    'official', 'promotion', 'bootleg', 'pseudo_release', 'withdrawn', 'cancelled'
);

ALTER TABLE releases
    ADD COLUMN packaging release_packaging,
    -- A set: each part once, in the enum's order.
    ADD COLUMN comes_with release_part[] NOT NULL DEFAULT '{}'
        CHECK (array_position(comes_with, NULL) IS NULL),
    ADD COLUMN status release_status,
    -- `YYYY`, `YYYY-MM` or `YYYY-MM-DD`, as `date` is.
    ADD COLUMN original_date text CHECK (original_date ~ '^[0-9]{4}(-[0-9]{2}(-[0-9]{2})?)?$');

ALTER TYPE release_field ADD VALUE 'packaging' AFTER 'release_type';
ALTER TYPE release_field ADD VALUE 'comes_with' AFTER 'packaging';
ALTER TYPE release_field ADD VALUE 'status' AFTER 'comes_with';
ALTER TYPE release_field ADD VALUE 'original_date' AFTER 'status';

-- What a Release is, for its history (ADR 0012), with the new fields.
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
                           'musicbrainz_track_id', k.musicbrainz_track_id
                       ))
                FROM tracks k JOIN media m ON m.id = k.medium_id WHERE m.release_id = r.id),
               '{}'::jsonb
           )
    FROM releases r JOIN texts t ON t.id = r.title_id
    WHERE r.id = ANY (ids)
$$;

