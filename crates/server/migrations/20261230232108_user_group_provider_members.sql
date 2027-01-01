-- Members a User group has from the identity provider (#1335, ADR 0023).

-- The names in the group claim at the User's last sign-in through the
-- provider. For User groups alone, and shown only to Admins.
ALTER TABLE users ADD COLUMN provider_groups text[] NOT NULL DEFAULT '{}';

-- The group of the provider's whose members are the User group's too, as the
-- claim names it.
ALTER TABLE user_groups ADD COLUMN provider_group text;

-- The identity provider the server runs with, which it writes here when it
-- starts (`user_groups::set_provider`): null without one. A User is in a
-- User group through this provider alone, so nobody is while it is off, or
-- while another has taken its place, and everybody is again once it is back.
CREATE TABLE identity_provider (
    one boolean PRIMARY KEY DEFAULT true CHECK (one),
    issuer text
);
INSERT INTO identity_provider DEFAULT VALUES;

-- Who is in each User group, and how: a row for a member an Admin added by
-- hand, and one for a member through the provider, so two for someone who is
-- both. What decides access reads this and nothing else: the function below,
-- and `access::Directory`.
CREATE VIEW user_group_memberships AS
    SELECT user_group_id, user_id, false AS from_provider
    FROM user_group_members
    UNION ALL
    SELECT g.id, u.id, true
    FROM identity_provider p
    JOIN users u ON u.issuer = p.issuer
    JOIN user_groups g ON g.provider_group = ANY (u.provider_groups);

-- As before (20261230214641_user_groups.sql), with the members from the
-- provider.
CREATE OR REPLACE FUNCTION access_to_collection(collection bigint, viewer bigint, admin boolean)
RETURNS collection_access
LANGUAGE sql STABLE
AS $$
    SELECT CASE
        WHEN admin OR c.owner_id = viewer THEN 'edit'::collection_access
        -- GREATEST passes over the NULL of someone without a Grant.
        ELSE GREATEST(
            c.household_access,
            (SELECT g.access FROM collection_grants g
             WHERE g.collection_id = c.id AND g.user_id = viewer),
            (SELECT max(g.access) FROM collection_user_group_grants g
             JOIN user_group_memberships m ON m.user_group_id = g.user_group_id
             WHERE g.collection_id = c.id AND m.user_id = viewer)
        )
    END
    FROM collections c
    WHERE c.id = collection
$$;
