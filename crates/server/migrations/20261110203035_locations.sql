-- Locations: the physical places Copies are kept, as a tree shared by every
-- Collection (Living room → Shelf 3 → Box A).

-- A place, inside its parent, or at the top when parent_id is NULL. Any
-- depth. A Location can't be deleted while it has sub-Locations or Copies.
CREATE TABLE locations (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    parent_id bigint REFERENCES locations ON DELETE RESTRICT,
    name text NOT NULL CHECK (name <> ''),
    notes text CHECK (notes <> ''),
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT locations_not_own_parent CHECK (parent_id <> id)
);
-- Siblings have different names, ignoring case, and so do the Locations at
-- the top (NULLS NOT DISTINCT). Two shelves may each hold a "Box A".
CREATE UNIQUE INDEX locations_name ON locations (parent_id, lower(name)) NULLS NOT DISTINCT;

-- Refuses to move a Location under itself or one of its descendants.
--
-- Two moves that are each fine can make a cycle together (A under B while
-- B goes under A), so every move takes the same transaction-level advisory
-- lock before looking. The second one then waits for the first to commit,
-- and, under READ COMMITTED, its check sees where the first one put things.
-- The key is arbitrary; nothing else uses it.
CREATE FUNCTION locations_refuse_cycle() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    PERFORM pg_advisory_xact_lock(7331030);
    IF EXISTS (
        WITH RECURSIVE ancestors (id, parent_id) AS (
            SELECT id, parent_id FROM locations WHERE id = NEW.parent_id
            UNION
            SELECT l.id, l.parent_id FROM locations l JOIN ancestors a ON l.id = a.parent_id
        )
        SELECT 1 FROM ancestors WHERE id = NEW.id
    ) THEN
        RAISE EXCEPTION 'location % would be inside itself', NEW.id
            USING ERRCODE = 'check_violation', CONSTRAINT = 'locations_no_cycle';
    END IF;
    RETURN NEW;
END
$$;
-- A new Location has no descendants, so only moves need checking.
CREATE TRIGGER locations_no_cycle
    BEFORE UPDATE OF parent_id ON locations
    FOR EACH ROW
    WHEN (NEW.parent_id IS NOT NULL AND NEW.parent_id IS DISTINCT FROM OLD.parent_id)
    EXECUTE FUNCTION locations_refuse_cycle();

-- Where a Copy is kept, if anyone has said: at most one Location.
ALTER TABLE copies ADD COLUMN location_id bigint REFERENCES locations ON DELETE RESTRICT;
CREATE INDEX copies_location_id ON copies (location_id);
