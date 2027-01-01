-- Pulling from MusicBrainz (#33): every disc ID of a Medium, the Variants as
-- fields of their own, and the pseudo-release snapshots a pull read.

-- A Medium's disc IDs: every table of contents its pressings have, so
-- ripping finds the Medium whichever pressing is in the drive. Replaces
-- media.disc_id, which kept one.
CREATE TABLE medium_disc_ids (
    medium_id bigint NOT NULL REFERENCES media ON DELETE CASCADE,
    -- 28 characters of MusicBrainz's base64 alphabet.
    disc_id text NOT NULL CHECK (disc_id ~ '^[A-Za-z0-9._]{27}-$'),
    PRIMARY KEY (medium_id, disc_id)
);
-- Ripping looks a Disc's Medium up by its disc ID. Not unique: pressings of
-- different Releases can share a table of contents.
CREATE INDEX medium_disc_ids_disc_id ON medium_disc_ids (disc_id);

INSERT INTO medium_disc_ids (medium_id, disc_id)
    SELECT id, disc_id FROM media WHERE disc_id IS NOT NULL;
DROP INDEX media_disc_id;
ALTER TABLE media DROP COLUMN disc_id;

-- The Variants of the Release's title, and of its Media's and Tracks'
-- titles: pulled apart from the Originals, since a source has them in other
-- documents (MusicBrainz's pseudo-releases).
ALTER TYPE release_field ADD VALUE 'title_variants' AFTER 'title';
ALTER TYPE release_field ADD VALUE 'tracklist_variants' AFTER 'tracklist';

-- The snapshots of related releases a pull read besides its own snapshot:
-- the MusicBrainz pseudo-releases Variants came from. With them, "changed
-- upstream since" compares what the pseudo-releases said then with what
-- they say now.
CREATE TABLE release_pull_related (
    release_id bigint NOT NULL,
    field release_field NOT NULL,
    snapshot_id bigint NOT NULL,
    PRIMARY KEY (release_id, field, snapshot_id),
    FOREIGN KEY (release_id, field)
        REFERENCES release_pulls (release_id, field) ON DELETE CASCADE,
    FOREIGN KEY (snapshot_id, release_id)
        REFERENCES source_snapshots (id, release_id) ON DELETE CASCADE
);
CREATE INDEX release_pull_related_snapshot ON release_pull_related (snapshot_id);
