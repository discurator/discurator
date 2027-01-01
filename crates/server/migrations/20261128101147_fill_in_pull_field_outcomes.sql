-- What a Fill-in pull came to for each chosen field of each object (#946),
-- for the result's per-field lines: by field name, its outcome (`filled`,
-- `had_value`, `source_empty`, `not_linked`, `no_snapshot`) and, for a
-- combined list, how many entries it gained. Empty for an object that
-- failed, and for the items of a run from before this.
ALTER TABLE fill_in_pull_items
    ADD COLUMN field_outcomes jsonb NOT NULL DEFAULT '{}';
