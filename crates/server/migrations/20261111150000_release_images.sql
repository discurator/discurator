-- Release images: scans and photos of a Release's packaging and of its
-- Media, uploaded or imported from the Cover Art Archive or Discogs.

-- What an image shows. `front` is the Release's front cover, the one cover
-- views show and Media libraries embed; the rest are as printed: the back,
-- a disc's label side (`cd`), the tray inlay, the booklet, the spine, the
-- obi, and in a box set each Medium's own sleeve, front and back.
CREATE TYPE image_kind AS ENUM (
    'front', 'back', 'cd', 'inlay', 'booklet', 'spine', 'obi',
    'sleeve_front', 'sleeve_back', 'other'
);

-- Where an image came from.
CREATE TYPE image_source AS ENUM ('upload', 'cover_art_archive', 'discogs');

-- One image file on the data volume, by the SHA-256 of its bytes, as it was
-- received: `images/<first two hex digits>/<sha256>`, with its thumbnails
-- beside it. Releases that have the same image share the file. A file no
-- Release image uses any more is deleted with its row (`images::collect`).
CREATE TABLE image_files (
    sha256 text PRIMARY KEY CHECK (sha256 ~ '^[0-9a-f]{64}$'),
    -- As sniffed from the bytes, never from a name or a header.
    mime_type text NOT NULL
        CHECK (mime_type IN ('image/jpeg', 'image/png', 'image/webp', 'image/gif')),
    -- In pixels, as shown (after any EXIF orientation).
    width integer NOT NULL CHECK (width > 0),
    height integer NOT NULL CHECK (height > 0),
    byte_size bigint NOT NULL CHECK (byte_size > 0),
    created_at timestamptz NOT NULL DEFAULT now()
);

-- One image of a Release, or of one of its Media. Images are ordered within
-- the Release's own (`medium_id` null) and within each Medium's, 1 to n.
CREATE TABLE release_images (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    release_id bigint NOT NULL REFERENCES releases ON DELETE CASCADE,
    -- The Medium it belongs to, one of the Release's; null for the
    -- Release's own packaging. A Medium the Release drops hands its images
    -- to the Release first (`images::detach_media`), so nothing references
    -- a Medium that is going: NO ACTION, checked at the end of the
    -- statement, lets deleting the whole Release cascade.
    medium_id bigint,
    kind image_kind NOT NULL,
    position integer NOT NULL CHECK (position > 0),
    comment text CHECK (comment <> ''),
    source image_source NOT NULL,
    -- The source's own id for the image: the Cover Art Archive's image id,
    -- or the file Discogs' image URL names. Null for uploads.
    source_id text CHECK (source_id <> ''),
    -- The URL it was downloaded from. Null for uploads.
    source_url text CHECK (source_url <> ''),
    sha256 text NOT NULL REFERENCES image_files ON DELETE RESTRICT,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT release_images_medium FOREIGN KEY (medium_id, release_id)
        REFERENCES media (id, release_id),
    -- The front is the Release's, never a Medium's.
    CONSTRAINT release_images_front_of_release CHECK (kind <> 'front' OR medium_id IS NULL),
    CONSTRAINT release_images_position UNIQUE NULLS NOT DISTINCT (release_id, medium_id, position)
        DEFERRABLE INITIALLY DEFERRED,
    -- A Release has each image once.
    CONSTRAINT release_images_file UNIQUE (release_id, sha256),
    -- ...and each image of a source once.
    CONSTRAINT release_images_source UNIQUE (release_id, source, source_id)
);
-- A Release has at most one front.
CREATE UNIQUE INDEX release_images_front ON release_images (release_id) WHERE kind = 'front';
CREATE INDEX release_images_medium_id ON release_images (medium_id) WHERE medium_id IS NOT NULL;
CREATE INDEX release_images_sha256 ON release_images (sha256);
