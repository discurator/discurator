-- Users an Admin has disabled (#1329, ADR 0023).

-- When. While it is set they can't sign in either way, and their tokens are
-- refused. Everything they own stays.
ALTER TABLE users ADD COLUMN disabled_at timestamptz;
