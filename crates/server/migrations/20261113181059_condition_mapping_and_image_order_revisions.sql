-- How many times a Collection's Discogs condition mapping, and a Release's
-- image order, have been replaced, so a save that started from an older one
-- is refused instead of putting back what its editor saw (#283, as #256).
ALTER TABLE discogs_accounts
    ADD COLUMN condition_mapping_revision bigint NOT NULL DEFAULT 1
    CHECK (condition_mapping_revision >= 1);
ALTER TABLE releases
    ADD COLUMN image_order_revision bigint NOT NULL DEFAULT 1
    CHECK (image_order_revision >= 1);
