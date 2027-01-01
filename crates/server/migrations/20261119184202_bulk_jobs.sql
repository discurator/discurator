-- Bulk jobs (#503, #80): one action on many Holdings of a Media library,
-- surveyed first, then planned as one Job per Holding (the dry run, listing
-- what each would leave behind), and executed together (`bulk/`).

-- Surveying the Holdings' folders for a bulk job: what is in them that
-- isn't theirs. Not used in this migration: a value added to an enum can't
-- be used in the transaction that adds it.
ALTER TYPE job_kind ADD VALUE 'bulk_survey';

-- What a bulk job does to each Holding. More come with #80 and #57.
CREATE TYPE bulk_job_action AS ENUM ('rename');

-- What a job that moves a Holding's folder does with the files in it that
-- aren't the Holding's: leaves them where they are (the old folder stays,
-- holding only them), brings them along as the Holding's Extra files, or
-- moves them to the library's trash.
CREATE TYPE left_behind_choice AS ENUM ('leave', 'bring', 'trash');

-- `surveying` until every surveyed folder is back, `planned` (the dry run)
-- until it is executed or cancelled, `executing` while the server makes
-- each Holding's job, `executed` once it has made them all (they run on
-- their own), or `cancelled`.
CREATE TYPE bulk_job_state AS ENUM ('surveying', 'planned', 'executing', 'executed', 'cancelled');

CREATE TABLE bulk_jobs (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    -- CASCADE: it is about the library's Holdings.
    media_library_id bigint NOT NULL REFERENCES media_libraries ON DELETE CASCADE,
    action bulk_job_action NOT NULL,
    left_behind left_behind_choice NOT NULL DEFAULT 'leave',
    state bulk_job_state NOT NULL DEFAULT 'surveying',
    created_by bigint REFERENCES users ON DELETE SET NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    planned_at timestamptz,
    executed_at timestamptz,
    cancelled_at timestamptz,
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX bulk_jobs_media_library_id ON bulk_jobs (media_library_id, id);
-- Executing ones, to carry on with after a restart.
CREATE INDEX bulk_jobs_executing ON bulk_jobs (id) WHERE state = 'executing';

-- Where one Holding of a bulk job is: being surveyed, planned (its steps
-- and what they do), skipped at planning or refused at executing (with
-- why), made into a job, or cancelled before that.
CREATE TYPE bulk_item_state AS ENUM ('surveying', 'planned', 'skipped', 'refused', 'job', 'cancelled');

CREATE TABLE bulk_job_items (
    bulk_job_id bigint NOT NULL REFERENCES bulk_jobs ON DELETE CASCADE,
    -- In the order the Holdings were given, and so executed.
    position integer NOT NULL CHECK (position >= 0),
    -- SET NULL: the item says what happened to it even once it's gone.
    holding_id bigint REFERENCES holdings ON DELETE SET NULL,
    -- The Holding's folder when it was added, for people.
    folder text NOT NULL,
    state bulk_item_state NOT NULL,
    -- Why it was skipped or refused.
    reason text,
    -- The survey of its folder: an operation of a `bulk_survey` job.
    survey_job_id bigint REFERENCES jobs ON DELETE SET NULL,
    survey_operation integer,
    -- Its plan (`bulk::ItemPlan`): the steps, and what they do.
    plan jsonb,
    -- The job it was made into.
    job_id bigint UNIQUE REFERENCES jobs ON DELETE SET NULL,
    PRIMARY KEY (bulk_job_id, position),
    UNIQUE (bulk_job_id, holding_id)
);
CREATE INDEX bulk_job_items_survey_job_id ON bulk_job_items (survey_job_id)
    WHERE survey_job_id IS NOT NULL;
CREATE INDEX bulk_job_items_holding_id ON bulk_job_items (holding_id)
    WHERE holding_id IS NOT NULL;
