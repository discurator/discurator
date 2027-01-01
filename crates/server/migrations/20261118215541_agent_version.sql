-- The version each Agent last said it runs, in its hello (#493): `1.2.0`, or
-- a development build's `1.3.0-dev.866+g14ea0d2`. NULL until it connects to
-- a server that keeps it.
ALTER TABLE agents ADD COLUMN agent_version text
    CONSTRAINT agents_agent_version_length CHECK (char_length(agent_version) <= 100);
