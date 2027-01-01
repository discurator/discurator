-- Admins from the provider's admin group, beside those from the command line
-- (#356, ADR 0005).
--
-- Two sources make a User an Admin, and each is kept in a column of its own
-- so neither undoes the other: `discurator-server users promote` and
-- `demote` change `admin_from_command_line`, and each sign-in through the
-- provider sets `admin_from_group` from whether the group claim holds
-- `DISCURATOR_OIDC_ADMIN_GROUP`. The command line stays the way back in when
-- the provider is down or misconfigured.
ALTER TABLE users RENAME COLUMN is_admin TO admin_from_command_line;
ALTER TABLE users ADD COLUMN admin_from_group boolean NOT NULL DEFAULT false;

-- Whether the User is an Admin: either source says so. Everything that asks
-- reads this, and nothing writes it.
ALTER TABLE users ADD COLUMN is_admin boolean NOT NULL
    GENERATED ALWAYS AS (admin_from_command_line OR admin_from_group) STORED;
