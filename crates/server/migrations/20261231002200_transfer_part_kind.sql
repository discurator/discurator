-- Removing what a fetch that didn't finish left beside its destination
-- (#1284). Not used in the transaction that adds it.
ALTER TYPE job_kind ADD VALUE 'transfer_clear_parts';
