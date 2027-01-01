-- Indexes so that confirming a Found album, and handing an Agent its next
-- job, cost the same however large the library (#537).

-- The folders inside a folder, as a range in bytewise order:
-- `holdings::occupant`.
CREATE INDEX holdings_folder_prefix ON holdings (media_library_id, (lower(folder) COLLATE "C"));

-- `jobs::take`, each time an Agent asks for a job: its jobs still running,
-- and those cut off, among every job it has had.
CREATE INDEX jobs_running ON jobs (agent_id, id) WHERE state = 'running';
CREATE INDEX jobs_cut_off ON jobs (agent_id, id) WHERE cut_off;
