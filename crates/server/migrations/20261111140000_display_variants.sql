-- Each User's display preferences (#37): a Variant preference list
-- (`text::Preferences`, checked by the server) deciding which form of every
-- name and title they are shown, and which their lists sort titles by.
-- Empty shows the Original.
ALTER TABLE users ADD COLUMN display_variants text[] NOT NULL DEFAULT '{}';

-- The tags in use, read by walking this index one distinct tag at a time
-- (`text::store::tags`), so a list sorting by preferred titles can rank
-- them without reading every Variant.
CREATE INDEX text_variants_tag ON text_variants (tag);
