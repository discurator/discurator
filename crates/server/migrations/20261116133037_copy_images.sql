-- Photos of one Copy (#85): damage, a signature, a sticker, proof of
-- condition. They are the Copy's own, apart from its Release's images, and
-- their files are kept with those (`image_files`, by hash), so a photo and
-- a Release image of the same bytes share one file.

CREATE TABLE copy_images (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    -- Deleting the Copy deletes its photos; `images::collect` then deletes
    -- the files nothing else uses.
    copy_id bigint NOT NULL REFERENCES copies ON DELETE CASCADE,
    -- 1, 2, 3, … within the Copy. Deferred, so a reorder can swap.
    position integer NOT NULL CHECK (position > 0),
    caption text CHECK (caption <> ''),
    sha256 text NOT NULL REFERENCES image_files ON DELETE RESTRICT,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT copy_images_position UNIQUE (copy_id, position) DEFERRABLE INITIALLY DEFERRED,
    -- A Copy has each photo once.
    CONSTRAINT copy_images_file UNIQUE (copy_id, sha256)
);
-- For collecting unused files and serving them.
CREATE INDEX copy_images_sha256 ON copy_images (sha256);
