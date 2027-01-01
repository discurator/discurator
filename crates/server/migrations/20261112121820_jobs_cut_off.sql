-- A job its connection's end cut off (#182): it ended while the Agent was
-- in an operation, so what that one did, and what the progress still on its
-- way said, weren't heard. The Agent sends those again when it reconnects,
-- and the server records them for such a job only.
ALTER TABLE jobs ADD COLUMN cut_off boolean NOT NULL DEFAULT false;
