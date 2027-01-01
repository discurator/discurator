-- What the native engine detected about each Drive (#815, ADR 0019), and
-- the two overrides a User may set: how to treat its cache, and whether to
-- use its C2 pointers.

-- The latest detection a Drive's Agent sent, as the protocol has it
-- (`DriveFeatures`, less the Drive it names), with when it arrived. One a
-- Drive at most; it goes with the Drive.
CREATE TABLE drive_features (
    drive_id bigint PRIMARY KEY REFERENCES drives (id) ON DELETE CASCADE,
    features jsonb NOT NULL,
    detected_at timestamptz NOT NULL DEFAULT now()
);

-- `detect` (the default), `none` (it doesn't cache), or `size` with
-- `cache_kib`.
ALTER TABLE drives
    ADD COLUMN cache_setting text NOT NULL DEFAULT 'detect'
        CHECK (cache_setting IN ('detect', 'none', 'size')),
    ADD COLUMN cache_kib integer
        CHECK (cache_kib BETWEEN 1 AND 1048576),
    ADD COLUMN c2_setting text NOT NULL DEFAULT 'detect'
        CHECK (c2_setting IN ('detect', 'off')),
    ADD CONSTRAINT drives_cache_kib_with_size
        CHECK ((cache_setting = 'size') = (cache_kib IS NOT NULL));
