-- Who stopped what ran (#1221): a User, or Discurator by itself, as when a
-- Mirror pauses. NULL for what wasn't stopped, and for what was before this.
-- The states keep their name, `cancelled`.
CREATE TYPE stopped_by AS ENUM ('user', 'server');

-- On a job (and a Rip session) from when it is asked to stop, while it still
-- runs; on the others with the state.
ALTER TABLE jobs ADD COLUMN stopped_by stopped_by;
ALTER TABLE bulk_jobs ADD COLUMN stopped_by stopped_by;
ALTER TABLE transfers ADD COLUMN stopped_by stopped_by;
ALTER TABLE scans ADD COLUMN stopped_by stopped_by;
ALTER TABLE rip_sessions ADD COLUMN stopped_by stopped_by;
ALTER TABLE fill_in_pulls ADD COLUMN stopped_by stopped_by;
ALTER TABLE link_searches ADD COLUMN stopped_by stopped_by;
