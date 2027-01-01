-- A running Rip's log so far (#762), as its Agent last sent it
-- (`AgentMessage::RipLog`); NULL until it sends one, as an older Agent
-- never does. Cleared when a Rip of the session starts.
ALTER TABLE rip_sessions ADD COLUMN log text;
