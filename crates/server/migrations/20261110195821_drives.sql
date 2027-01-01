-- Drives: the optical drives on each Agent, as the Agent reports them over
-- its WebSocket (`drives.rs`).

-- One optical drive on an Agent. The Agent reports every Drive it has when it
-- connects and whenever that changes; a Drive it no longer reports is marked
-- absent, never deleted, because Rips will reference the Drive they were
-- made in.
CREATE TABLE drives (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    agent_id bigint NOT NULL REFERENCES agents ON DELETE CASCADE,
    -- What recognises the Drive in the Agent's next report: its vendor,
    -- model and serial number, or without a serial, where it is attached
    -- (see `drives::identity`). Opaque to clients.
    identity text NOT NULL CHECK (identity <> ''),
    -- From the Agent's latest report that had the Drive: its device path
    -- (`/dev/sr0`), which can change at every boot, and what the drive says
    -- it is.
    device text NOT NULL CHECK (device <> ''),
    vendor text NOT NULL,
    model text NOT NULL,
    serial text CHECK (serial <> ''),
    port text CHECK (port <> ''),
    -- Whether the Agent's latest report had it.
    present boolean NOT NULL DEFAULT true,
    -- What people call it, if they named it.
    name text CHECK (name <> ''),
    -- The read offset in samples: the AccurateRip drive offset list's for the
    -- vendor and model, looked up at every report, and the one set by hand,
    -- which wins. Both are kept so it stays visible where the offset comes
    -- from.
    looked_up_offset integer CHECK (looked_up_offset BETWEEN -10000 AND 10000),
    offset_override integer CHECK (offset_override BETWEEN -10000 AND 10000),
    first_seen_at timestamptz NOT NULL DEFAULT now(),
    -- When an Agent's report last had it.
    last_seen_at timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX drives_identity ON drives (agent_id, identity);
