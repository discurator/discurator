-- Trigram matching for fuzzy search over titles, names and their Variants.
-- pg_trgm is a trusted extension: the database owner can create it without
-- being a superuser.
CREATE EXTENSION IF NOT EXISTS pg_trgm;
