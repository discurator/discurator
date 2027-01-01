-- The names of what was changed, folded as search compares them, so the feed
-- of Change sets can be filtered by one (#1234).
ALTER TABLE changes ADD COLUMN label_folded text
    GENERATED ALWAYS AS (search_fold(label)) STORED;
CREATE INDEX changes_label_folded ON changes USING gin (label_folded gin_trgm_ops);
