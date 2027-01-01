-- A signed-in User connecting their identity at the provider (#1332, ADR
-- 0023): a sign-in that puts the identity on them rather than signing anyone
-- in. It is the session's that started it, and goes with it, so one from a
-- session that has ended can't be finished.
ALTER TABLE oidc_sign_ins
    ADD COLUMN connecting_session bytea REFERENCES sessions ON DELETE CASCADE;
