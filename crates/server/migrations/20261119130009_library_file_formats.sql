-- Holdings in MP3, M4A, Ogg Vorbis and Opus as well as FLAC (ADR 0010,
-- #500). Each file's audio format, as its Agent found it by its content:
-- one it tags, measures and hashes the audio of, or NULL for anything else.
-- A track file without one is kept as it is (APE, WavPack, WMA, DSF, WAV…):
-- tracked, hashed whole, renamed and verified, never retagged.
ALTER TABLE library_files
    ADD COLUMN audio_format text
        CHECK (audio_format IN ('flac', 'mp3', 'mp4', 'ogg_vorbis', 'opus'));

-- Every file so far with an audio hash is FLAC, the only format there was.
UPDATE library_files SET audio_format = 'flac' WHERE audio_sha256 IS NOT NULL;

-- An audio hash is of an audio format's encoded audio, so one goes with
-- the other.
ALTER TABLE library_files
    ADD CONSTRAINT library_files_audio_hash CHECK (audio_sha256 IS NULL OR audio_format IS NOT NULL);
