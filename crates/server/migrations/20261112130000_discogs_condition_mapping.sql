-- What a Collection's Discogs account's own condition options mean
-- (`discogs/conditions.rs`). An option of Media Condition or Sleeve
-- Condition whose text names no grade ("OK", "Needs Cleaning") means
-- nothing to Discurator until the User maps it to a grade, or to not
-- graded. Both tables go with the link, and hold options by their text, as
-- the fields kept of the account do: a refresh that no longer finds an
-- option drops what was chosen for it.

-- The User's mapping of an option to a grade.
CREATE TABLE discogs_condition_mappings (
    collection_id bigint NOT NULL
        REFERENCES discogs_accounts (collection_id) ON DELETE CASCADE,
    -- The field's Discogs id, as `discogs_fields` has it. Not a foreign
    -- key: the fields are replaced whole on each refresh.
    field_id integer NOT NULL,
    -- The option, as Discogs has it.
    option text NOT NULL,
    -- The grade it means; null is not graded.
    grade sleeve_condition,
    PRIMARY KEY (collection_id, field_id, option)
);

-- Which option a Copy's grade is pushed to Discogs as, when several of a
-- field's options mean that grade.
CREATE TABLE discogs_condition_pushes (
    collection_id bigint NOT NULL
        REFERENCES discogs_accounts (collection_id) ON DELETE CASCADE,
    field_id integer NOT NULL,
    -- The grade; null is not graded.
    grade sleeve_condition,
    option text NOT NULL,
    CONSTRAINT discogs_condition_pushes_grade
        UNIQUE NULLS NOT DISTINCT (collection_id, field_id, grade)
);
