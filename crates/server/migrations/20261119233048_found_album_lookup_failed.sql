-- Why matching couldn't ask every source about a Found album (#79): a
-- source that didn't answer, for people, so the review can offer to match
-- it again. NULL when every source asked answered; cleared by matching
-- again.
ALTER TABLE found_albums ADD COLUMN lookup_failed text;
