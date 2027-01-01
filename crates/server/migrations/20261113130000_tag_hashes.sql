-- What a track file's catalogue tags are, as Discurator last wrote them
-- (`jobs::tags::written`): a digest of every field `tag_track` sets, in
-- order. A retag skips a file whose planned tags have the same digest.
-- NULL when not known: a file tagged before this, or one a check found
-- changed outside Discurator, or written in part. The next retag writes it.
ALTER TABLE library_files
    ADD COLUMN tags_sha256 text CHECK (tags_sha256 ~ '^[0-9a-f]{64}$');
