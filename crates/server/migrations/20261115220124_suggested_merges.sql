-- Suggested merges (#400): pairs of Artists that are likely one performer,
-- found by a search an Admin runs (`suggested_merges.rs`), for a User to
-- merge (#398) or dismiss.

CREATE TYPE suggested_merge_kind AS ENUM (
    -- MusicBrainz ties one's MusicBrainz ID to the other's Discogs ID.
    'confirmed',
    -- Their names are the same, ignoring case, accents, punctuation and a
    -- leading "The".
    'possible'
);

CREATE TABLE suggested_merges (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    -- The pair, the lower id first. Merging or deleting either drops it.
    artist_id bigint NOT NULL REFERENCES artists ON DELETE CASCADE,
    other_id bigint NOT NULL REFERENCES artists ON DELETE CASCADE,
    kind suggested_merge_kind NOT NULL,
    -- Both Artists' revisions when it was found: once either changes (given
    -- the missing ID, say), it isn't suggested until a search finds it again.
    artist_revision bigint NOT NULL,
    other_revision bigint NOT NULL,
    found_at timestamptz NOT NULL DEFAULT now(),
    -- A dismissed pair stays, so no search suggests it again.
    dismissed_at timestamptz,
    CONSTRAINT suggested_merges_ordered CHECK (artist_id < other_id),
    CONSTRAINT suggested_merges_pair UNIQUE (artist_id, other_id)
);
CREATE INDEX suggested_merges_other_id ON suggested_merges (other_id);

CREATE TYPE suggested_merge_search_state AS ENUM ('running', 'finished', 'failed', 'interrupted');

-- The latest search; running it again starts a new run on the same row.
CREATE TABLE suggested_merge_searches (
    one boolean PRIMARY KEY DEFAULT true CONSTRAINT suggested_merge_searches_one CHECK (one),
    state suggested_merge_search_state NOT NULL,
    started_at timestamptz NOT NULL DEFAULT now(),
    finished_at timestamptz,
    -- The Artists to ask MusicBrainz about, and how many have been.
    to_ask integer NOT NULL DEFAULT 0 CHECK (to_ask >= 0),
    asked integer NOT NULL DEFAULT 0 CHECK (asked >= 0),
    -- Lookups that failed (MusicBrainz busy or unreachable).
    failed integer NOT NULL DEFAULT 0 CHECK (failed >= 0),
    -- What the run found, once it has finished.
    confirmed integer NOT NULL DEFAULT 0 CHECK (confirmed >= 0),
    possible integer NOT NULL DEFAULT 0 CHECK (possible >= 0),
    -- Why a failed or interrupted run stopped, for people.
    error text
);
