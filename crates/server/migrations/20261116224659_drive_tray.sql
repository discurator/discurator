-- A Drive's tray, as its Agent last said (#438): open or closed, or NULL
-- when the drive can't tell or the Agent is too old to say. The Ripping
-- page offers Eject for a closed tray, Close tray for an open one, and both
-- when it isn't known.
CREATE TYPE drive_tray AS ENUM ('open', 'closed');
ALTER TABLE drives ADD COLUMN tray drive_tray;
