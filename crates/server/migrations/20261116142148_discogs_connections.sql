-- Discogs through OAuth (#86): a User connects their Discogs account once,
-- through the deployment's Discogs app, and links Collections to it rather
-- than pasting a personal access token. Tokens still work.

-- A User's connection: the account, and the access token and its secret,
-- each sealed with the server's secret key for the User.
CREATE TABLE discogs_connections (
    user_id bigint PRIMARY KEY REFERENCES users ON DELETE CASCADE,
    discogs_user_id bigint NOT NULL,
    username text NOT NULL,
    token bytea NOT NULL,
    token_secret bytea NOT NULL,
    connected_at timestamptz NOT NULL DEFAULT now(),
    -- When Discogs last accepted it.
    verified_at timestamptz NOT NULL DEFAULT now()
);

-- A request token, from asking Discogs until it sends the User back with
-- the verifier. Its secret is sealed. Kept an hour at most.
CREATE TABLE discogs_oauth_requests (
    token text PRIMARY KEY,
    user_id bigint NOT NULL REFERENCES users ON DELETE CASCADE,
    secret bytea NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX discogs_oauth_requests_user_id ON discogs_oauth_requests (user_id);

-- A link made through a User's connection names it. Its `token` then holds
-- a sealed marker instead of a token, made anew each time, so a refresh can
-- still tell the link was made again meanwhile. Disconnecting leaves the
-- link without either, to link again, as an expired token does.
ALTER TABLE discogs_accounts
    ADD COLUMN through_connection boolean NOT NULL DEFAULT false,
    ADD COLUMN connection_user_id bigint REFERENCES discogs_connections ON DELETE SET NULL,
    ADD CONSTRAINT discogs_accounts_connection
        CHECK (through_connection OR connection_user_id IS NULL);
CREATE INDEX discogs_accounts_connection_user_id ON discogs_accounts (connection_user_id)
    WHERE connection_user_id IS NOT NULL;
