ALTER TABLE following_failures
    -- Whether it failed when it was last to be moved out of another
    -- Holding's way. Until its next try the Holding isn't moved for that
    -- again. A file that can't get where it is to go may still leave where
    -- it is.
    ADD COLUMN in_the_way boolean NOT NULL DEFAULT false;
