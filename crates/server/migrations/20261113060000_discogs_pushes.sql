-- Pushing Copies to their Collections' Discogs accounts
-- (`discogs/push.rs`): what is to be pushed, and how the last push went.

CREATE TYPE discogs_push_kind AS ENUM ('update', 'remove');
CREATE TYPE discogs_push_state AS ENUM ('pending', 'running', 'done', 'failed');
CREATE TYPE discogs_removal_reason AS ENUM ('deleted', 'moved');

-- One push to Discogs. An `update` is a Copy's own: it adds the Copy to its
-- Collection's account when it isn't an item there yet, then sets the
-- item's folder and fields to the Copy's. A Copy has at most one, kept
-- after it is done, so it says how the Copy's last push went. A `remove`
-- takes one item out of an account's collection: a deleted Copy's, or a
-- moved Copy's in the account it left.
CREATE TABLE discogs_pushes (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    kind discogs_push_kind NOT NULL,
    -- Whose account: an update's Copy's Collection, a removal's the one the
    -- item is in. Not the link's, so a removal outlives an unlink and fails
    -- for people to see instead of vanishing.
    collection_id bigint NOT NULL REFERENCES collections ON DELETE CASCADE,
    -- An update's Copy; a removal's, while it exists.
    copy_id bigint REFERENCES copies ON DELETE SET NULL,
    -- What a removal removes, as it was when it was asked for: the
    -- account, and the item by its instance and release.
    discogs_user_id bigint,
    username text,
    instance_id bigint CHECK (instance_id > 0),
    discogs_release_id bigint CHECK (discogs_release_id > 0),
    reason discogs_removal_reason,
    -- A removal waits for this update (the moved Copy added to its new
    -- account) to be done.
    after_id bigint REFERENCES discogs_pushes ON DELETE SET NULL,
    state discogs_push_state NOT NULL DEFAULT 'pending',
    -- Saved again while it was running: it runs once more.
    again boolean NOT NULL DEFAULT false,
    -- Attempts since it was last asked for, and when the next one is due.
    attempts integer NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    next_attempt_at timestamptz NOT NULL DEFAULT now(),
    -- An add was sent then and whether Discogs made the item isn't known
    -- yet: the next attempt looks for it before adding again.
    adding_since timestamptz,
    -- What couldn't be pushed, for people: `[{field, message}]`.
    problems jsonb NOT NULL DEFAULT '[]',
    -- Why the last attempt failed, for people.
    error text,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    finished_at timestamptz,
    CONSTRAINT discogs_pushes_update CHECK (
        kind <> 'update' OR (reason IS NULL AND instance_id IS NULL AND after_id IS NULL)),
    CONSTRAINT discogs_pushes_remove CHECK (
        kind <> 'remove' OR (reason IS NOT NULL AND instance_id IS NOT NULL
                             AND discogs_user_id IS NOT NULL AND username IS NOT NULL))
);
CREATE UNIQUE INDEX discogs_pushes_copy ON discogs_pushes (copy_id) WHERE kind = 'update';
CREATE INDEX discogs_pushes_copy_id ON discogs_pushes (copy_id);
CREATE INDEX discogs_pushes_due ON discogs_pushes (next_attempt_at) WHERE state = 'pending';
CREATE INDEX discogs_pushes_collection ON discogs_pushes (collection_id, id);
CREATE INDEX discogs_pushes_after_id ON discogs_pushes (after_id);
