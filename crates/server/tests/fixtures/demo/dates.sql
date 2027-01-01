-- The demo's Rips, Holdings and jobs are made in the minute before the
-- screenshots: say they happened a few hours after each Copy was added.
-- web/demo/load.setup.ts runs this last.

UPDATE rips SET ripped_at = c.created_at + interval '3 hours' + make_interval(mins => 9 * m.position)
FROM discs d JOIN copies c ON c.id = d.copy_id JOIN media m ON m.id = d.medium_id
WHERE d.id = rips.disc_id;

UPDATE holdings SET created_at = made.at, updated_at = made.at
FROM (SELECT f.holding_id, max(r.ripped_at) + interval '1 minute' AS at
      FROM library_files f JOIN rips r ON r.id = f.rip_id GROUP BY f.holding_id) made
WHERE made.holding_id = holdings.id;

UPDATE jobs SET created_at = made.at, queued_at = made.at, started_at = made.at,
                finished_at = made.at + interval '20 seconds', updated_at = made.at + interval '20 seconds'
FROM (SELECT hj.job_id, max(r.ripped_at) + interval '1 minute' AS at
      FROM holding_jobs hj JOIN media m ON m.release_id = hj.release_id JOIN rips r ON r.medium_id = m.id
      GROUP BY hj.job_id) made
WHERE made.job_id = jobs.id AND jobs.state = 'succeeded';
