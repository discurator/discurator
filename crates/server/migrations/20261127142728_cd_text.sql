-- A disc's CD-TEXT (#820): what the Agent's native engine read from the
-- lead-in, as the protocol has it (`CdText`), kept with the disc while it
-- is in its Drive, and with the Rip made of it. NULL for a disc without
-- any, an Agent that reads none, and every Rip from before.
ALTER TABLE rip_sessions ADD COLUMN cd_text jsonb;
ALTER TABLE rips ADD COLUMN cd_text jsonb;
