-- Removing a Holding: a job that moves its files to the library's trash
-- and removes the folders they leave empty (`holdings::remove`).
ALTER TYPE job_kind ADD VALUE 'remove_holding';
