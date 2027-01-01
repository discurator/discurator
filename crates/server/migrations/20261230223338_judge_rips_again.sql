-- Judge the recorded Rips again (#1357). A match in one database no longer
-- confirms a Track when everything else speaks against it: its passes
-- weren't clean, the other database has the Track with other checksums, and
-- only 1 or 2 rips match. Such a Track is Suspect now, and so is its Rip.
-- The rest of the rule (`Verdict::of_track`) is as it was, so no other Rip's
-- Verdict changes.
--
-- Only the Verdict changes, in its column and in the evidence, which say the
-- same: no file is moved, and Holdings keep their files. Each Track's own
-- Verdict is worked out whenever the evidence is read. Imported Rips are
-- judged by the same rule; their `clean` is in the evidence too. A Migrated
-- Rip's evidence is placeholders, so it keeps 0.11's Verdict.
UPDATE rips
SET verdict = 'suspect',
    verification = jsonb_set(verification, '{verdict}', '"suspect"')
WHERE origin <> 'migrated'
  AND verdict <> 'suspect'
  AND EXISTS (
      SELECT 1
      FROM jsonb_array_elements(verification -> 'tracks') AS track,
           LATERAL (VALUES (track -> 'accuraterip', track -> 'ctdb'),
                           (track -> 'ctdb', track -> 'accuraterip')) AS pair (one, other)
      WHERE track -> 'clean' = 'false'
        AND one ->> 'status' = 'matched'
        AND (one ->> 'confidence')::bigint <= 2
        AND other ->> 'status' = 'mismatched'
  );
