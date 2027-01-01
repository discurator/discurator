-- The Discogs items of deleted Copies that stayed on Discogs (#542): a
-- Copy deleted without removing its item, which undoing the deletion gives
-- back, so the restored Copy is pushed to its own item rather than added
-- as another. Kept while the Copy is gone; the restore takes its row.
CREATE TABLE deleted_copy_items (
    copy_id bigint PRIMARY KEY,
    collection_id bigint NOT NULL REFERENCES collections ON DELETE CASCADE,
    instance_id bigint NOT NULL,
    deleted_at timestamptz NOT NULL DEFAULT now()
);
