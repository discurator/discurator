-- How each User has chosen to see Users named (#1427): by full name, username
-- or both, as `users::UserNames` serialises it. NULL is not chosen: the web
-- app then uses its default. A value this version doesn't know reads as not
-- chosen.
ALTER TABLE users
    ADD COLUMN user_names text;
