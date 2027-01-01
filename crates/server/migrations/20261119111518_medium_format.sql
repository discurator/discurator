-- A Format for each Medium, as published (ADR 0009, #497). A Release can mix
-- them, so it belongs to the Medium, and a Disc's is its Medium's. Only CD
-- Discs can be ripped.
CREATE TYPE medium_format AS ENUM (
    'cd', 'vinyl', 'cassette', 'dvd', 'blu_ray', 'digital_media', 'other'
);

ALTER TABLE media ADD COLUMN format medium_format;

-- What the sources' names are here: copies of the tables in `formats.rs` as
-- they are now. Only this migration uses them.
CREATE FUNCTION pg_temp.musicbrainz_format(name text) RETURNS medium_format
LANGUAGE sql IMMUTABLE AS $$
    SELECT CASE
        WHEN nullif(btrim(name), '') IS NULL THEN 'cd'
        WHEN lower(btrim(name)) IN (
            'cd', '8cm cd', 'blu-spec cd', 'blu-spec cd2', 'cd+g', 'cd-r', 'cdv',
            'copy control cd', 'dts cd', 'dualdisc', 'dualdisc (cd side)', 'dvdplus',
            'dvdplus (cd side)', 'enhanced cd', 'hdcd', 'hqcd', 'hybrid sacd',
            'hybrid sacd (cd layer)', 'minimax cd', 'mixed mode cd', 'shm-cd', 'uhqcd'
        ) THEN 'cd'
        WHEN lower(btrim(name)) IN (
            'vinyl', '7" vinyl', '10" vinyl', '12" vinyl', 'flexi-disc', '7" flexi-disc'
        ) THEN 'vinyl'
        WHEN lower(btrim(name)) IN ('cassette', 'microcassette') THEN 'cassette'
        WHEN lower(btrim(name)) IN (
            'dvd', 'dvd-audio', 'dvd-video', 'dvd-r video', 'dualdisc (dvd side)',
            'dualdisc (dvd-audio side)', 'dualdisc (dvd-video side)', 'dvdplus (dvd side)',
            'dvdplus (dvd-audio side)', 'dvdplus (dvd-video side)'
        ) THEN 'dvd'
        WHEN lower(btrim(name)) IN ('blu-ray', 'blu-ray-r') THEN 'blu_ray'
        WHEN lower(btrim(name)) IN (
            'digital media', 'download card', 'usb flash drive', 'sd card', 'slotmusic'
        ) THEN 'digital_media'
        ELSE 'other'
    END::medium_format
$$;

CREATE FUNCTION pg_temp.discogs_format(name text, descriptions jsonb) RETURNS medium_format
LANGUAGE sql IMMUTABLE AS $$
    SELECT CASE
        WHEN lower(btrim(name)) = 'sacd' THEN
            CASE WHEN EXISTS (
                SELECT FROM jsonb_array_elements_text(
                    CASE jsonb_typeof(descriptions) WHEN 'array' THEN descriptions
                        ELSE '[]'::jsonb END
                ) d
                WHERE lower(btrim(d)) = 'hybrid'
            ) THEN 'cd' ELSE 'other' END
        WHEN lower(btrim(name)) IN ('hybrid', 'cd', 'cdr', 'cdv') THEN 'cd'
        WHEN lower(btrim(name)) IN ('vinyl', 'flexi-disc', 'lathe cut') THEN 'vinyl'
        WHEN lower(btrim(name)) IN ('cassette', 'microcassette') THEN 'cassette'
        WHEN lower(btrim(name)) IN ('dvd', 'dvdr') THEN 'dvd'
        WHEN lower(btrim(name)) IN ('blu-ray', 'blu-ray-r', 'ultra hd blu-ray') THEN 'blu_ray'
        WHEN lower(btrim(name)) IN ('file', 'memory stick') THEN 'digital_media'
        ELSE 'other'
    END::medium_format
$$;

-- Each Release's newest Snapshot of the release it is linked to, and the
-- Format of each of that release's media, in order: MusicBrainz's media by
-- position, as its mapping sorts them, or Discogs' formats repeated by their quantity, leaving out the ones
-- that are packaging ('All Media', 'Box Set').
CREATE TEMPORARY TABLE snapshot_formats ON COMMIT DROP AS
WITH newest AS (
    SELECT DISTINCT ON (r.id) r.id AS release_id, s.source, s.payload
    FROM releases r
    JOIN source_snapshots s ON s.release_id = r.id
        AND ((s.source = 'musicbrainz' AND s.external_id = r.musicbrainz_id::text)
          OR (s.source = 'discogs' AND s.external_id = r.discogs_id::text))
    ORDER BY r.id, s.fetched_at DESC, s.id DESC
)
SELECT n.release_id,
       row_number() OVER (
           PARTITION BY n.release_id
           ORDER BY CASE jsonb_typeof(m.medium->'position')
                   WHEN 'number' THEN (m.medium->>'position')::numeric
               END NULLS FIRST,
               m.ord
       ) AS position,
       pg_temp.musicbrainz_format(m.medium->>'format') AS format
FROM newest n
CROSS JOIN LATERAL jsonb_array_elements(
    CASE jsonb_typeof(n.payload->'media') WHEN 'array' THEN n.payload->'media'
        ELSE '[]'::jsonb END
) WITH ORDINALITY m(medium, ord)
WHERE n.source = 'musicbrainz'
UNION ALL
SELECT n.release_id,
       row_number() OVER (PARTITION BY n.release_id ORDER BY f.ord, copy) AS position,
       pg_temp.discogs_format(f.format->>'name', f.format->'descriptions') AS format
FROM newest n
CROSS JOIN LATERAL jsonb_array_elements(
    CASE jsonb_typeof(n.payload->'formats') WHEN 'array' THEN n.payload->'formats'
        ELSE '[]'::jsonb END
) WITH ORDINALITY f(format, ord)
CROSS JOIN LATERAL generate_series(1, CASE
    WHEN f.format->>'qty' ~ '^\s*[0-9]{1,3}\s*$'
        THEN greatest(btrim(f.format->>'qty')::int, 1)
    ELSE 1
END) copy
WHERE n.source = 'discogs'
  AND coalesce(f.format->>'name', '') NOT IN ('All Media', 'Box Set');

-- A Medium takes its Format from the Snapshot only where the Snapshot's
-- media line up with the Release's Media: as many, so the nth is Medium n.
UPDATE media m
SET format = sf.format
FROM snapshot_formats sf
WHERE sf.release_id = m.release_id
  AND sf.position = m.position
  AND (SELECT count(*) FROM snapshot_formats o WHERE o.release_id = m.release_id)
    = (SELECT count(*) FROM media o WHERE o.release_id = m.release_id);

-- Every other Medium is a CD, as every Release was until now.
UPDATE media SET format = 'cd' WHERE format IS NULL;

ALTER TABLE media ALTER COLUMN format SET NOT NULL;

-- Browse filters Releases by their Media's Formats.
CREATE INDEX media_format ON media (format, release_id);

-- Pulling the Formats from a Snapshot is a field of its own, after the
-- tracklist (which makes any Medium the source adds).
ALTER TYPE release_field ADD VALUE 'formats' AFTER 'tracklist';
