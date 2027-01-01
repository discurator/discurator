-- Each User's view of each list (#364): items per page and the table's
-- hidden columns, by list, as `users::ListViews` serialises them.
ALTER TABLE users ADD COLUMN list_views jsonb NOT NULL DEFAULT '{}'::jsonb;
