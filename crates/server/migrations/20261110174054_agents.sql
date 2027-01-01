-- Agents: the programs on the ripping and library machines that do the disc
-- and file work on the server's behalf (ADR 0006).

-- An Agent, registered by a User. It authenticates with a bearer token that
-- is shown once, when it is generated; only its SHA-256 is stored, so a copy
-- of the database can't be used to act as an Agent. Regenerating the token
-- overwrites the hash, which is what invalidates the old one.
CREATE TABLE agents (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name text NOT NULL CHECK (name <> ''),
    -- Whether it has Drives to rip with.
    can_rip boolean NOT NULL,
    -- Whether Media libraries can live on its machine.
    can_host_media_libraries boolean NOT NULL,
    -- A disabled Agent's token is refused until it is enabled again.
    enabled boolean NOT NULL DEFAULT true,
    token_hash bytea NOT NULL UNIQUE,
    created_at timestamptz NOT NULL DEFAULT now(),
    token_created_at timestamptz NOT NULL DEFAULT now(),
    -- The last request the Agent authenticated, if any.
    last_seen_at timestamptz
);
-- Names are unique regardless of case, so "Kitchen" and "kitchen" can't
-- both exist and be confused for each other.
CREATE UNIQUE INDEX agents_name ON agents (lower(name));
