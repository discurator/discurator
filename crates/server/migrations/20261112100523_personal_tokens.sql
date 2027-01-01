-- Admins, and Users' personal API tokens (ADR 0005).

-- Whether the User is an admin. Only the server's command line changes it
-- (`discurator-server users promote`), since there is no password to recover
-- an admin account with.
ALTER TABLE users ADD COLUMN is_admin boolean NOT NULL DEFAULT false;

-- A token a User made for a script or another program to act as them. Like
-- an Agent's, it is shown once, when it is made; only its SHA-256 is stored,
-- so a copy of the database can't be used to act as the User. Revoking it
-- deletes the row.
CREATE TABLE personal_tokens (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    user_id bigint NOT NULL REFERENCES users ON DELETE CASCADE,
    -- What it is for, so its User can tell their tokens apart.
    name text NOT NULL CHECK (name <> ''),
    token_hash bytea NOT NULL UNIQUE,
    created_at timestamptz NOT NULL DEFAULT now(),
    -- The last request it authenticated, to the minute, if any.
    last_used_at timestamptz
);
-- A User's token names are unique regardless of case. The index also finds
-- a User's tokens.
CREATE UNIQUE INDEX personal_tokens_name ON personal_tokens (user_id, lower(name));
