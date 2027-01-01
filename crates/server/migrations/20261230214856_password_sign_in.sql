-- Users who sign in with a username and password (#1327, ADR 0023), beside
-- or instead of the identity provider.
--
-- `issuer` and `subject`, the identity at the provider, are now both there or
-- both null, and so are `username` and `password_hash`. Every User has at
-- least one of the two pairs.
ALTER TABLE users
    ALTER COLUMN issuer DROP NOT NULL,
    ALTER COLUMN subject DROP NOT NULL,
    -- Null until someone an Admin added has signed in.
    ALTER COLUMN last_sign_in_at DROP NOT NULL,
    ALTER COLUMN last_sign_in_at DROP DEFAULT,
    ADD COLUMN username text,
    -- An Argon2id hash as a PHC string, with its parameters and salt.
    ADD COLUMN password_hash text,
    -- When this password was chosen or made. A sign-in checks that it is
    -- still the one it verified before it starts a session. Rehashing the
    -- same password leaves it.
    ADD COLUMN password_set_at timestamptz,
    -- Set for a Temporary password: when it stops working.
    ADD COLUMN password_expires_at timestamptz,
    ADD CONSTRAINT users_identity CHECK ((issuer IS NULL) = (subject IS NULL)),
    ADD CONSTRAINT users_password CHECK (
        (username IS NULL) = (password_hash IS NULL)
        AND (username IS NULL) = (password_set_at IS NULL)
        AND (password_expires_at IS NULL OR password_hash IS NOT NULL)
    ),
    ADD CONSTRAINT users_can_sign_in CHECK (issuer IS NOT NULL OR password_hash IS NOT NULL);

-- Usernames are unique whatever their case.
CREATE UNIQUE INDEX users_username ON users (lower(username));
