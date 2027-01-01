-- Users, created on their first OIDC sign-in (ADR 0005), and the server-side
-- sessions behind the web app's cookie.

-- A person who signs in. The OIDC issuer and subject together identify them;
-- name and email are copied from the provider's claims at every sign-in.
CREATE TABLE users (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    issuer text NOT NULL,
    subject text NOT NULL,
    name text NOT NULL,
    email text,
    created_at timestamptz NOT NULL DEFAULT now(),
    last_sign_in_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (issuer, subject)
);

-- A signed-in browser. The cookie carries a random token; only its SHA-256
-- is stored, so a copy of the database can't be used to sign in.
CREATE TABLE sessions (
    token_hash bytea PRIMARY KEY,
    user_id bigint NOT NULL REFERENCES users ON DELETE CASCADE,
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL
);
CREATE INDEX sessions_user_id ON sessions (user_id);
CREATE INDEX sessions_expires_at ON sessions (expires_at);

-- A sign-in in progress: sent to the provider, not yet back. Keyed by the
-- OAuth `state`, which the browser also holds in a cookie, and used once.
CREATE TABLE oidc_sign_ins (
    state text PRIMARY KEY,
    nonce text NOT NULL,
    pkce_verifier text NOT NULL,
    return_to text NOT NULL,
    expires_at timestamptz NOT NULL
);
CREATE INDEX oidc_sign_ins_expires_at ON oidc_sign_ins (expires_at);
