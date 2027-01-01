-- What each Agent said it can do beyond its protocol version, in its last
-- hello (#917): `discurator_protocol::Hello::features`, such as
-- `picard_extra_tags`. Empty for an Agent from before features, or one that
-- hasn't connected since.
ALTER TABLE agents
    ADD COLUMN features text[] NOT NULL DEFAULT '{}';
