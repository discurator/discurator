-- An edit of a track's tags or cover reaches a Mirror on another Agent
-- without the audio (#1173, ADR 0021).

-- How long the audio is that an `audio_sha256` is of, as Agents hash it: what
-- of a file isn't audio is its size without that. A fact about the audio
-- alone, so no file's row has it, and none goes out of date.
CREATE TABLE audio_sizes (
    audio_sha256 text PRIMARY KEY CHECK (audio_sha256 ~ '^[0-9a-f]{64}$'),
    bytes bigint NOT NULL CHECK (bytes >= 0)
);

-- The file's own size, when what goes through the spool is only what of it
-- isn't audio: `size` is that then. Null when the whole file goes.
ALTER TABLE transfer_files ADD COLUMN whole_size bigint CHECK (whole_size > size);
