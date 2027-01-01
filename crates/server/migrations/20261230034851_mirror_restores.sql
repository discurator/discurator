-- Restoring a source library's files from its Mirror (#1178, ADR 0021): a
-- bulk job of its own action, whose items each become a Transfer of its own
-- kind, from the Mirror to the library it follows.
-- Not used in this migration: a value added to an enum can't be used in the
-- transaction that adds it.
ALTER TYPE transfer_kind ADD VALUE 'restore';
ALTER TYPE bulk_job_action ADD VALUE 'restore';

ALTER TABLE transfers
    -- A restore of damaged or missing files into a Holding that is there:
    -- cancelling it removes nothing.
    ADD COLUMN repairs boolean NOT NULL DEFAULT false;

ALTER TABLE transfer_files
    -- The file in the Mirror's trash that a restore copies: its trash folder
    -- isn't emptied meanwhile. SET NULL: the trash can be emptied by hand on
    -- the disk, or its library deleted.
    ADD COLUMN trashed_file_id bigint REFERENCES trashed_files ON DELETE SET NULL;
CREATE INDEX transfer_files_trashed_file_id ON transfer_files (trashed_file_id)
    WHERE trashed_file_id IS NOT NULL;

ALTER TABLE removed_holdings
    -- The source's Holding it was made into again, from when its restore
    -- begins: what the Mirror takes its own files back from its trash for.
    -- SET NULL: the source has that no longer either.
    ADD COLUMN restored_holding_id bigint REFERENCES holdings ON DELETE SET NULL;
CREATE INDEX removed_holdings_restored ON removed_holdings (restored_holding_id)
    WHERE restored_holding_id IS NOT NULL;

ALTER TABLE removed_holding_files
    -- A verify had found it wasn't as it should be, so its hashes are those
    -- found, and it isn't restored.
    ADD COLUMN damaged boolean NOT NULL DEFAULT false;

ALTER TABLE bulk_job_items
    -- For a restore: the Removed Holding it is of, instead of a Holding.
    -- SET NULL: the item says what happened to it even once it's gone.
    ADD COLUMN removed_holding_id bigint REFERENCES removed_holdings ON DELETE SET NULL,
    -- For a restore of damaged files: only these, picked by name.
    ADD COLUMN restore_files text[],
    -- For a restore refused because its Release was deleted: the Change set
    -- to undo first.
    ADD COLUMN undo_change_set_id bigint REFERENCES change_sets ON DELETE SET NULL;
CREATE UNIQUE INDEX bulk_job_items_removed_holding_id
    ON bulk_job_items (removed_holding_id, bulk_job_id) WHERE removed_holding_id IS NOT NULL;
CREATE INDEX bulk_job_items_undo_change_set_id ON bulk_job_items (undo_change_set_id)
    WHERE undo_change_set_id IS NOT NULL;

-- The Holdings a restore made and hasn't filled: neither compared nor matched
-- with a Mirror's until it has succeeded, or what it put there couldn't be
-- removed again and so stays.
-- (Compared as text: the value was added above.)
CREATE VIEW unfinished_restores AS
SELECT t.target_holding_id AS holding_id
FROM transfers t
WHERE t.kind::text = 'restore' AND NOT t.repairs AND t.state <> 'succeeded'
  AND t.target_holding_id IS NOT NULL
  AND NOT (t.state = 'cancelled'
           AND EXISTS (SELECT 1 FROM transfer_jobs tj JOIN jobs j ON j.id = tj.job_id
                       WHERE tj.transfer_id = t.id AND j.kind = 'remove_holding'
                         AND j.state IN ('failed', 'cancelled')));

-- The files in a library's trash that a restore still needs. A failed one can
-- be retried, so it does until it is cancelled.
CREATE VIEW held_trash AS
SELECT f.trashed_file_id, t.id AS transfer_id
FROM transfer_files f JOIN transfers t ON t.id = f.transfer_id
WHERE f.trashed_file_id IS NOT NULL AND t.state IN ('copying', 'failed');

-- What can be restored from each Mirror (`following::restorable`).
CREATE VIEW restorable AS
-- Those it has forgotten: in its trash, or still at their places.
SELECT CASE WHEN c.in_place = 0 THEN 'removed'
            WHEN r.removal = 'keep' THEN 'kept'
            WHEN f.paused IS NOT NULL THEN 'waiting'
            ELSE 'removed' END AS kind,
       r.media_library_id, f.source_media_library_id, r.id AS removed_holding_id,
       NULL::bigint AS holding_id, r.release_id, r.release_title, r.folder, r.number,
       c.files, c.bytes, c.damaged_in_mirror, r.removed_at AS since,
       c.in_place > 0 AND f.paused IS NULL AND r.removal IS DISTINCT FROM 'keep' AS going,
       t.id AS transfer_id
FROM following_libraries f
JOIN removed_holdings r ON r.media_library_id = f.media_library_id
CROSS JOIN LATERAL (
    SELECT count(*) AS files, coalesce(sum(size), 0)::bigint AS bytes,
           count(*) FILTER (WHERE trashed_file_id IS NULL) AS in_place,
           count(*) FILTER (WHERE damaged) AS damaged_in_mirror
    FROM removed_holding_files WHERE removed_holding_id = r.id) c
LEFT JOIN LATERAL (
    SELECT id FROM transfers
    WHERE kind::text = 'restore' AND target_holding_id = r.restored_holding_id
      AND state <> 'succeeded' ORDER BY id DESC LIMIT 1) t ON true
WHERE f.kind = 'mirror' AND c.files > 0 AND (r.restored_holding_id IS NULL OR t.id IS NOT NULL)
UNION ALL
-- Its Holdings that the source has no longer, and that aren't about to go.
SELECT CASE WHEN v.removal = 'keep' THEN 'kept' ELSE 'waiting' END,
       v.media_library_id, f.source_media_library_id, NULL, v.holding_id, v.release_id, NULL,
       v.folder, v.number, c.files, c.bytes, c.damaged_in_mirror, NULL, false, t.id
FROM following_libraries f
JOIN following_removals v ON v.media_library_id = f.media_library_id AND v.holding_id IS NOT NULL
CROSS JOIN LATERAL (
    SELECT count(*) AS files, coalesce(sum(size), 0)::bigint AS bytes,
           count(*) FILTER (WHERE verification <> 'intact') AS damaged_in_mirror
    FROM library_files WHERE holding_id = v.holding_id) c
LEFT JOIN LATERAL (
    SELECT id FROM transfers
    WHERE kind::text = 'restore' AND holding_id = v.holding_id AND state IN ('copying', 'failed')
    ORDER BY id DESC LIMIT 1) t ON true
WHERE f.kind = 'mirror' AND c.files > 0
  AND (v.removal = 'keep' OR (v.removal IS NULL AND f.paused IS NOT NULL))
UNION ALL
-- The source's with files found damaged or missing, that it has too.
SELECT 'damaged', f.media_library_id, f.source_media_library_id, NULL, s.id, s.release_id, NULL,
       s.folder, s.number, c.files, c.bytes, 0, c.since, false, t.id
FROM following_libraries f
CROSS JOIN LATERAL (
    SELECT holding_id, count(*) AS files, sum(size)::bigint AS bytes, min(verified_at) AS since
    FROM library_files
    WHERE media_library_id = f.source_media_library_id AND verification <> 'intact'
      AND holding_id IS NOT NULL
    GROUP BY holding_id) c
JOIN holdings s ON s.id = c.holding_id
LEFT JOIN LATERAL (
    SELECT id FROM transfers
    WHERE kind::text = 'restore' AND target_holding_id = s.id AND repairs
      AND state IN ('copying', 'failed') ORDER BY id DESC LIMIT 1) t ON true
WHERE f.kind = 'mirror'
  AND EXISTS (SELECT 1 FROM holdings o
              WHERE o.source_holding_id = s.id AND o.media_library_id = f.media_library_id);
