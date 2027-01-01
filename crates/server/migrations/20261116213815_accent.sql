-- Each User's accent colour in the web app (#434), as `users::Accent`
-- serialises it. A value no version knows any more reads as orange.
ALTER TABLE users ADD COLUMN accent text NOT NULL DEFAULT 'orange';
