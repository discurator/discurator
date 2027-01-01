-- What each User has chosen for how the web app looks and reads (#1154), as
-- `users::Theme` and `users::TimeDisplay` serialise it, an IANA time zone
-- name, BCP 47 language tags, and rows per page. NULL is not chosen: the web
-- app then uses its default or the browser's. A value this version doesn't
-- know reads as not chosen.
ALTER TABLE users
    ADD COLUMN theme text,
    ADD COLUMN time_display text,
    ADD COLUMN time_zone text,
    ADD COLUMN format_locale text,
    ADD COLUMN time_locale text,
    ADD COLUMN page_size bigint;
