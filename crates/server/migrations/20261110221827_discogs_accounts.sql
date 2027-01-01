-- Each Collection's link to the Discogs account whose collection it is, and
-- what Discurator keeps of that account: its folders and its collection's
-- custom fields.

-- A Collection links to at most one Discogs account (the primary key), and
-- a Discogs account to at most one Collection (discogs_accounts_account,
-- on Discogs' own id for the account, which outlives a change of username).
CREATE TABLE discogs_accounts (
    collection_id bigint PRIMARY KEY REFERENCES collections ON DELETE CASCADE,
    discogs_user_id bigint NOT NULL CHECK (discogs_user_id > 0),
    -- As Discogs last said, from its identity endpoint.
    username text NOT NULL CHECK (username <> ''),
    -- The account's personal access token, sealed with the server's secret
    -- key (crate::secret_key): a format byte, the nonce, then the
    -- ciphertext and its tag. Never stored or returned in the clear.
    token bytea NOT NULL,
    linked_at timestamptz NOT NULL DEFAULT now(),
    -- When Discogs last accepted the token.
    verified_at timestamptz NOT NULL,
    -- When the folders and fields below were last fetched.
    refreshed_at timestamptz,
    CONSTRAINT discogs_accounts_account UNIQUE (discogs_user_id)
);

-- The account's collection folders, as Discogs listed them: 0 is "All" and
-- 1 "Uncategorized", on every account. Replaced whole on each refresh.
CREATE TABLE discogs_folders (
    collection_id bigint NOT NULL REFERENCES discogs_accounts ON DELETE CASCADE,
    id bigint NOT NULL CHECK (id >= 0),
    name text NOT NULL,
    -- How many collection items it held when fetched.
    count integer NOT NULL,
    -- Its place in Discogs' list.
    position integer NOT NULL,
    PRIMARY KEY (collection_id, id)
);

-- The account's collection fields: Media Condition (1), Sleeve Condition
-- (2) and Notes (3) on every account, and any the account added, such as
-- Sleeve Type. A dropdown's options are the account's own. Replaced whole on
-- each refresh.
CREATE TABLE discogs_fields (
    collection_id bigint NOT NULL REFERENCES discogs_accounts ON DELETE CASCADE,
    id integer NOT NULL CHECK (id > 0),
    name text NOT NULL,
    -- `dropdown` or `textarea`, as Discogs calls them.
    kind text NOT NULL,
    position integer NOT NULL,
    public boolean NOT NULL,
    -- A dropdown's options, in order; NULL for a textarea.
    options text[],
    -- A textarea's height in lines; NULL for a dropdown.
    lines integer,
    PRIMARY KEY (collection_id, id)
);
