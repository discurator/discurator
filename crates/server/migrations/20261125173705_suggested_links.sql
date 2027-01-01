-- Suggested links (ADR 0014, #697): a Link search looks, for Releases (and,
-- from #698, Artists) linked to one of MusicBrainz and Discogs, for their
-- entry in the other, and keeps what it finds as Suggested links for a User
-- to link or dismiss.

-- A Change set linking Suggested links says so.
ALTER TYPE system_run ADD VALUE 'suggested_link';

CREATE TYPE suggested_link_kind AS ENUM ('release', 'artist');

CREATE TYPE link_search_state AS ENUM ('running', 'finished', 'failed', 'interrupted', 'cancelled');

-- The latest Link search: one at a time for the household.
CREATE TABLE link_searches (
    one boolean PRIMARY KEY DEFAULT true CONSTRAINT link_searches_one CHECK (one),
    state link_search_state NOT NULL,
    -- Who started it: Discogs is asked with their token.
    user_id bigint REFERENCES users ON DELETE SET NULL,
    -- The source to look in; NULL is whichever each object lacks.
    source metadata_source,
    -- Also search objects with a pending Suggested link for the source.
    search_again boolean NOT NULL,
    -- Also search objects whose Suggested link for the source is dismissed.
    include_dismissed boolean NOT NULL,
    started_at timestamptz NOT NULL DEFAULT now(),
    finished_at timestamptz,
    total integer NOT NULL DEFAULT 0 CHECK (total >= 0),
    searched integer NOT NULL DEFAULT 0 CHECK (searched >= 0),
    -- Objects a source failed for (busy, unreachable).
    failed integer NOT NULL DEFAULT 0 CHECK (failed >= 0),
    -- Objects whose best candidate is of each strength.
    strong integer NOT NULL DEFAULT 0 CHECK (strong >= 0),
    good integer NOT NULL DEFAULT 0 CHECK (good >= 0),
    weak integer NOT NULL DEFAULT 0 CHECK (weak >= 0),
    -- Searched Releases nothing was found for.
    nothing integer NOT NULL DEFAULT 0 CHECK (nothing >= 0),
    -- Why a failed or interrupted search stopped, for people.
    error text
);

-- What the latest search takes, in order, so an interrupted one carries on
-- where it stopped. No foreign key: an object deleted meanwhile is skipped.
CREATE TABLE link_search_items (
    position integer PRIMARY KEY,
    kind suggested_link_kind NOT NULL,
    object_id bigint NOT NULL,
    done boolean NOT NULL DEFAULT false
);

CREATE TABLE suggested_links (
    id bigserial PRIMARY KEY,
    kind suggested_link_kind NOT NULL,
    release_id bigint REFERENCES releases ON DELETE CASCADE,
    artist_id bigint REFERENCES artists ON DELETE CASCADE,
    -- The source looked in: the one the object lacks.
    source metadata_source NOT NULL,
    -- At most five, best first: `suggested_links::Candidate`.
    candidates jsonb NOT NULL DEFAULT '[]',
    -- The fetched candidates' documents, by external ID, so linking needs
    -- no request: `{"<id>": {"raw": …, "related": [["<id>", …]]}}`.
    documents jsonb NOT NULL DEFAULT '{}',
    -- The best candidate's strength, for filtering.
    best text CHECK (best IN ('weak', 'good', 'strong')),
    -- What failed while looking, for people; the candidates are what was
    -- found before it.
    lookup_failed text,
    dismissed boolean NOT NULL DEFAULT false,
    -- Who dismissed it and when, the name as it was then.
    dismissed_by_id bigint REFERENCES users ON DELETE SET NULL,
    dismissed_by_name text,
    dismissed_at timestamptz,
    found_at timestamptz NOT NULL DEFAULT now(),
    searched_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT suggested_links_object CHECK (
        (kind = 'release') = (release_id IS NOT NULL)
        AND (kind = 'artist') = (artist_id IS NOT NULL)
    ),
    CONSTRAINT suggested_links_release UNIQUE (release_id, source),
    CONSTRAINT suggested_links_artist UNIQUE (artist_id, source)
);

CREATE INDEX suggested_links_found ON suggested_links (found_at DESC, id DESC);
