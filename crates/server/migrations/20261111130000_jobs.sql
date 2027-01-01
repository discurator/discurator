-- Jobs: plans of file operations in a Media library, carried out by its
-- Agent (ADR 0006). See "Planner and jobs" in docs/agents/rewrite.md.

-- planned: made, and shown as a dry run; nothing is sent until it is
--   executed.
-- queued: waiting for its Agent, which may be offline.
-- running: handed to the Agent, which is carrying it out.
-- succeeded, failed, cancelled: finished.
CREATE TYPE job_state AS ENUM (
    'planned',
    'queued',
    'running',
    'succeeded',
    'failed',
    'cancelled'
);

-- What a job is for. Holdings (#56), transfers (#57), tag rewrites (#58),
-- ReplayGain and verifying (#60) add theirs.
CREATE TYPE job_kind AS ENUM (
    -- Operations someone listed through the API.
    'manual'
);

CREATE TABLE jobs (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    kind job_kind NOT NULL,
    -- The Agent that carries it out. Its jobs go with it.
    agent_id bigint NOT NULL REFERENCES agents ON DELETE CASCADE,
    -- The library it works in. A job outlives its library as history; one
    -- not run yet fails when it is handed out without it.
    media_library_id bigint REFERENCES media_libraries ON DELETE SET NULL,
    state job_state NOT NULL DEFAULT 'planned',
    -- The protocol's operations, in order: exactly what the Agent is sent.
    operations jsonb NOT NULL CHECK (jsonb_typeof(operations) = 'array'),
    operation_count integer NOT NULL
        CHECK (operation_count = jsonb_array_length(operations)),
    -- Someone asked a running job to stop after the operation it is in.
    cancel_requested boolean NOT NULL DEFAULT false,
    -- Why it failed.
    error text,
    created_by bigint REFERENCES users ON DELETE SET NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    queued_at timestamptz,
    started_at timestamptz,
    finished_at timestamptz,
    updated_at timestamptz NOT NULL DEFAULT now(),
    CHECK ((state IN ('succeeded', 'failed', 'cancelled')) = (finished_at IS NOT NULL))
);
-- Handing out an Agent's next job, in the order they were queued.
CREATE INDEX jobs_queue ON jobs (agent_id, id) WHERE state = 'queued';
CREATE INDEX jobs_agent ON jobs (agent_id, id);
CREATE INDEX jobs_media_library ON jobs (media_library_id);

-- How each operation the Agent carried out ended: one row per operation,
-- in the order they ran, until one wasn't done.
CREATE TABLE job_results (
    job_id bigint NOT NULL REFERENCES jobs ON DELETE CASCADE,
    -- Its index in jobs.operations.
    operation integer NOT NULL CHECK (operation >= 0),
    -- The protocol's OperationOutcome.
    outcome jsonb NOT NULL,
    finished_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (job_id, operation)
);

-- What happened to a job, for people: queued, handed out, each operation
-- that wasn't done, cancelled, interrupted.
CREATE TABLE job_log (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    job_id bigint NOT NULL REFERENCES jobs ON DELETE CASCADE,
    at timestamptz NOT NULL DEFAULT now(),
    message text NOT NULL
);
CREATE INDEX job_log_job ON job_log (job_id, id);
