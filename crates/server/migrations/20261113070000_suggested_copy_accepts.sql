-- Accepting suggested Copies in the background (`suggested_copies.rs`):
-- a Collection's latest accept run, and what it did with each suggestion,
-- so a run of thousands isn't tied to one request and its results can be
-- read as it goes.

CREATE TYPE suggested_copy_accept_state AS ENUM ('running', 'finished', 'failed', 'interrupted');
CREATE TYPE suggested_copy_accept_outcome AS ENUM ('pending', 'accepted', 'skipped');

-- One row per Collection: its latest run. Starting again after a run that
-- failed or was interrupted carries it on, on the same row.
CREATE TABLE suggested_copy_accepts (
    -- Goes with the link, as the suggestions do.
    collection_id bigint PRIMARY KEY
        REFERENCES discogs_accounts (collection_id) ON DELETE CASCADE,
    state suggested_copy_accept_state NOT NULL,
    -- The run's identity: a run whose row has another stops.
    started_at timestamptz NOT NULL DEFAULT now(),
    finished_at timestamptz,
    -- Why a failed or interrupted run stopped, for people.
    error text
);

-- The suggestions a run accepts, in the order it takes them, and what
-- became of each.
CREATE TABLE suggested_copy_accept_items (
    collection_id bigint NOT NULL
        REFERENCES suggested_copy_accepts (collection_id) ON DELETE CASCADE,
    -- No reference: accepting deletes the suggestion.
    suggested_copy_id bigint NOT NULL,
    position integer NOT NULL CHECK (position >= 0),
    outcome suggested_copy_accept_outcome NOT NULL DEFAULT 'pending',
    -- An accepted one's Copy and Release (SET NULL: deleted since).
    copy_id bigint REFERENCES copies ON DELETE SET NULL,
    release_id bigint REFERENCES releases ON DELETE SET NULL,
    release_created boolean NOT NULL DEFAULT false,
    -- Why a skipped one was, for people.
    reason text,
    done_at timestamptz,
    PRIMARY KEY (collection_id, suggested_copy_id),
    CONSTRAINT suggested_copy_accept_items_skipped
        CHECK ((outcome = 'skipped') = (reason IS NOT NULL)),
    CONSTRAINT suggested_copy_accept_items_done
        CHECK ((outcome = 'pending') = (done_at IS NULL))
);
CREATE INDEX suggested_copy_accept_items_order
    ON suggested_copy_accept_items (collection_id, position);
CREATE INDEX suggested_copy_accept_items_copy_id ON suggested_copy_accept_items (copy_id);
CREATE INDEX suggested_copy_accept_items_release_id ON suggested_copy_accept_items (release_id);
