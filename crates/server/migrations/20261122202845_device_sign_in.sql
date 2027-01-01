-- Device sign-in (ADR 0013, #588): the Mac app signs in through the server's
-- sign-in page and gets a Device token.

-- A one-time code the server hands a native app's redirect once its User
-- allows the sign-in, for the app to exchange, with the PKCE verifier of the
-- challenge it started with, for a token (RFC 7636). Only its SHA-256 is
-- kept. Exchanging it deletes it, whether or not the exchange succeeds, and
-- it expires within minutes. The exchange is kept apart from what it issues:
-- `client` says what the code is for, so MCP's OAuth sign-in (#466) can
-- issue its own kind of token through the same codes.
CREATE TYPE authorization_client AS ENUM ('mac_app');

CREATE TABLE authorization_codes (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    code_hash bytea NOT NULL UNIQUE,
    user_id bigint NOT NULL REFERENCES users ON DELETE CASCADE,
    client authorization_client NOT NULL,
    -- The device the app runs on, as it named itself: "Ptah".
    device text NOT NULL CHECK (device <> ''),
    -- The S256 challenge: base64url of the verifier's SHA-256.
    code_challenge text NOT NULL,
    redirect_uri text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL
);
CREATE INDEX authorization_codes_expires_at ON authorization_codes (expires_at);

-- A User's tokens are personal API tokens, which they make for their scripts,
-- or Device tokens, which the Mac app gets by signing in: one per Mac, named
-- "Mac app on <device>", for the REST API only and never Read-only. Both
-- authenticate alike and are revoked alike.
CREATE TYPE token_kind AS ENUM ('personal', 'device');

ALTER TABLE personal_tokens
    ADD COLUMN kind token_kind NOT NULL DEFAULT 'personal',
    ADD CONSTRAINT personal_tokens_device_scope
        CHECK (kind = 'personal' OR (api AND NOT mcp AND NOT read_only));

-- Names are unique per User and kind, so a script's token can't take the
-- name a Mac's would have.
DROP INDEX personal_tokens_name;
CREATE UNIQUE INDEX personal_tokens_name ON personal_tokens (user_id, kind, lower(name));

-- A Change set made with a Device token is "via the Mac app", and names its
-- token as one made with a personal API token does. The new value can't be
-- used in the transaction that adds it, so the check compares text.
ALTER TYPE change_via ADD VALUE 'device' BEFORE 'system';
ALTER TABLE change_sets
    DROP CONSTRAINT change_sets_token,
    ADD CONSTRAINT change_sets_token
        CHECK ((via::text IN ('token', 'mcp', 'device')) = (token_id IS NOT NULL));
