-- Two-factor sign-in with an authenticator app (#1333, ADR 0023).

ALTER TABLE users
    -- The secret the app makes its codes from, sealed with the server's
    -- secret key. While it is set, signing in with the password takes a code.
    ADD COLUMN two_factor_secret bytea,
    -- The 30 seconds, counted from 1970, whose code was used last. That code
    -- and older ones are refused, so each works once.
    ADD COLUMN two_factor_last_step bigint,
    -- A secret they were shown, sealed too, until the first code from it
    -- turns two-factor on.
    ADD COLUMN two_factor_offered bytea,
    ADD COLUMN two_factor_offered_at timestamptz,
    ADD CONSTRAINT users_two_factor CHECK (
        (two_factor_secret IS NULL) = (two_factor_last_step IS NULL)
        AND (two_factor_offered IS NULL) = (two_factor_offered_at IS NULL)
        -- It comes after a password.
        AND (password_hash IS NOT NULL
             OR (two_factor_secret IS NULL AND two_factor_offered IS NULL))
    );
