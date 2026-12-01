-- Speed: the calendar and the problems report work out every date from each video's release,
-- through local_to_utc and planned_videos. Both did far more work than needed, so those pages
-- took a second or more once there were a few thousand videos. Nothing here changes a result.

-- 1. local_to_utc as one expression. The first version used a FROM clause, which stops
-- Postgres inlining a SQL function, so each call was a separate function call (about 7
-- microseconds). As one expression Postgres folds it into the query. It checks first whether
-- the zone's offset a day earlier is the same as now, which is true for nearly every time of
-- the year; then Postgres's own reading is right and nothing more is worked out. Only near a
-- clock change does it work out the iCalendar rule: a local time that happens twice (clocks
-- going back) is the first of the two; a local time in a gap (clocks going forward) is read
-- with the offset from before the jump. It is no longer STRICT, because a STRICT function
-- can't be inlined; a NULL time or zone still gives NULL.
CREATE OR REPLACE FUNCTION local_to_utc(local_time TIMESTAMP, zone TEXT) RETURNS TIMESTAMPTZ
LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT CASE
        -- No change of offset in the day before: Postgres's reading stands.
        WHEN ((local_time AT TIME ZONE zone) - INTERVAL '1 day') AT TIME ZONE zone
             = ((local_time AT TIME ZONE zone) AT TIME ZONE zone) - INTERVAL '1 day'
        THEN local_time AT TIME ZONE zone
        -- Near a change: `earlier` reads the time with the offset in force a day before.
        WHEN ((local_time - ((((local_time AT TIME ZONE zone) - INTERVAL '1 day') AT TIME ZONE zone)
                             - (((local_time AT TIME ZONE zone) - INTERVAL '1 day') AT TIME ZONE 'UTC')))
                  AT TIME ZONE 'UTC') AT TIME ZONE zone = local_time
         AND (local_time - ((((local_time AT TIME ZONE zone) - INTERVAL '1 day') AT TIME ZONE zone)
                           - (((local_time AT TIME ZONE zone) - INTERVAL '1 day') AT TIME ZONE 'UTC')))
                  AT TIME ZONE 'UTC' < local_time AT TIME ZONE zone
        THEN (local_time - ((((local_time AT TIME ZONE zone) - INTERVAL '1 day') AT TIME ZONE zone)
                           - (((local_time AT TIME ZONE zone) - INTERVAL '1 day') AT TIME ZONE 'UTC')))
                  AT TIME ZONE 'UTC'
        ELSE local_time AT TIME ZONE zone
    END
$$;

-- 2. planned_videos works out each video's finish once. The finish is the earliest upload
-- deadline over its publications that go out, else its release. It was read through
-- publication_times, which joins videos, series and time zones again for every publication;
-- the same minimum comes straight from the publication's channel. `OFFSET 0` keeps it a
-- separate step, so a view that lists a video's milestones or stages reads one finish per
-- video instead of working it out again for every row, and local_to_utc gets a plain value
-- it can fold in.
CREATE OR REPLACE VIEW planned_videos AS
SELECT v.*, tz.code AS zone, f.finish_local,
       local_to_utc(v.release_local, tz.code) AS release_at,
       local_to_utc(f.finish_local, tz.code) AS finish_at
  FROM videos v
  JOIN series s      ON s.pkid = v.series_id
  JOIN time_zones tz ON tz.pkid = s.time_zone_id
 CROSS JOIN LATERAL (
       SELECT coalesce((SELECT min(v.release_local + coalesce(ch.follow_delay, INTERVAL '0')
                                   - ch.upload_lead)
                          FROM publications p
                          JOIN channels ch        ON ch.pkid = p.channel_id AND ch.archived_at IS NULL
                          JOIN workflow_states ws ON ws.pkid = p.state_id
                         WHERE p.video_id = v.pkid AND p.archived_at IS NULL
                           AND ws.code NOT IN ('not_needed', 'removed')),
                       v.release_local) AS finish_local
        OFFSET 0) f;
