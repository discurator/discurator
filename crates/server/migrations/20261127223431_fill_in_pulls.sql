-- The Fill-in pull (#869, ADR 0020): chosen fields pulled over many
-- Releases or Artists at once, filling only what is empty. One runs at a
-- time for the household, as the Link search does.
ALTER TYPE system_run ADD VALUE 'fill_in';

CREATE TYPE fill_in_state AS ENUM ('running', 'finished', 'failed', 'interrupted', 'cancelled');

-- What one Release or Artist came to.
CREATE TYPE fill_in_outcome AS ENUM ('filled', 'unchanged', 'skipped', 'failed');

CREATE TABLE fill_in_pulls (
    one boolean PRIMARY KEY DEFAULT true CHECK (one),
    state fill_in_state NOT NULL,
    -- Who started it, or last carried it on: Discogs is asked with their
    -- token.
    user_id bigint REFERENCES users ON DELETE SET NULL,
    -- What it fills, and from where (`fill_in::Fields`).
    fields jsonb NOT NULL,
    -- The key of its one Change set, which carrying it on adds to.
    change_set_key uuid NOT NULL,
    -- When it started, or was last carried on: a run still finishing its
    -- object after a cancel finds the run isn't its own any more.
    started_at timestamptz NOT NULL DEFAULT now(),
    finished_at timestamptz,
    error text
);

CREATE TABLE fill_in_pull_items (
    position integer PRIMARY KEY,
    kind suggested_link_kind NOT NULL,
    object_id bigint NOT NULL,
    -- Null until it is gone through.
    outcome fill_in_outcome,
    -- The fields filled (`labels`, `artist_type`, ...).
    filled text[] NOT NULL DEFAULT '{}',
    -- Why it was skipped or failed, for people.
    reason text
);
CREATE INDEX fill_in_pull_items_next ON fill_in_pull_items (position) WHERE outcome IS NULL;
