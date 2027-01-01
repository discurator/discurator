-- The Suggested links linking deleted (#753), each as it was, with the
-- Change set that linked it: undoing that Change set puts it back, waiting
-- in the queue again, unless its object has been linked to the source
-- another way meanwhile. Gone with the Change set's rows, never otherwise.
CREATE TABLE linked_suggested_links (
    change_set_id bigint NOT NULL REFERENCES change_sets ON DELETE CASCADE,
    -- The `suggested_links` row, `to_jsonb`.
    suggested_link jsonb NOT NULL
);
CREATE INDEX linked_suggested_links_change_set ON linked_suggested_links (change_set_id);
