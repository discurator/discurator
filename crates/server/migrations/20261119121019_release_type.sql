-- A Release type (#499): what kind of Release it is, from MusicBrainz's
-- release group or Discogs' format descriptions. NULL while unknown: a pull
-- fills it, field by field like the others.
CREATE TYPE release_type AS ENUM (
    'album', 'single', 'ep', 'compilation', 'live', 'soundtrack', 'other'
);

ALTER TABLE releases ADD COLUMN release_type release_type;

-- Browse filters Releases by it.
CREATE INDEX releases_release_type ON releases (release_type) WHERE release_type IS NOT NULL;

-- Pulled as a field of its own, after the genre.
ALTER TYPE release_field ADD VALUE 'release_type' AFTER 'genre';
