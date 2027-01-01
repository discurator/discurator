-- Bulk jobs that change no folder (#80): fixing tags, ReplayGain and
-- verifying, planned without a survey.
ALTER TYPE bulk_job_action ADD VALUE 'fix_tags';
ALTER TYPE bulk_job_action ADD VALUE 'replay_gain';
ALTER TYPE bulk_job_action ADD VALUE 'verify';
