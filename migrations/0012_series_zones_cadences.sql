-- Series own their time zone, and cadences become rules with their own video templates.
--
-- * A series' time zone is the clock everything about its videos counts on: the release
--   (videos.release_local), follower delays, upload leads, the finish, milestones, stage
--   deadlines, shoot needs and its cadences. Channels no longer have a time zone at all. Each
--   series takes the zone its primary channel had, so no release moves.
-- * A series has a start and an optional end. How many episodes its cadences plan between them
--   is worked out (series_planned_count), never stored.
-- * A cadence is a rule, read from English on the screen ("every Monday at 10:00", "the first
--   and third Wednesday of the month at 18:00"), and the video template its slots start from.
--   A series can have several, so Mondays can use one template and Fridays another. The rule
--   is stored in the parts an iCalendar RRULE has: a frequency, an interval, weekdays, places
--   in the month, days of the month and a clock time.
-- * The stage 8 cycle-and-offset cadences carried no template, so they can't become rules.
--   Their tables are dropped; every row they held stays in the audit log.

SELECT set_config('app.request_id', gen_random_uuid()::text, true);

-- ===== Series own the time zone =====
ALTER TABLE series ADD COLUMN time_zone_id UUID REFERENCES time_zones(pkid);
ALTER TABLE series ADD COLUMN starts_at TIMESTAMPTZ;
ALTER TABLE series ADD COLUMN ends_at TIMESTAMPTZ;
-- The start: the earliest release in the series, or when it was made.
UPDATE series s
   SET time_zone_id = ch.time_zone_id,
       starts_at = least(s.created_at,
                         (SELECT min(local_to_utc(v.release_local, tz.code)) FROM videos v
                           WHERE v.series_id = s.pkid))
  FROM channels ch JOIN time_zones tz ON tz.pkid = ch.time_zone_id
 WHERE ch.pkid = s.primary_channel_id;
ALTER TABLE series ALTER COLUMN time_zone_id SET NOT NULL;
ALTER TABLE series ALTER COLUMN starts_at SET NOT NULL;
ALTER TABLE series ADD CONSTRAINT series_dates_ok CHECK (ends_at IS NULL OR ends_at > starts_at);

-- The views that turn clock times into moments now read the series' zone. Same columns, so
-- the views built on them stand.
CREATE OR REPLACE VIEW publication_times AS
SELECT p.pkid AS publication_id, p.video_id, p.calendar_id, p.channel_id, ch.name AS channel,
       ch.is_primary, p.state_id, ws.code AS state,
       ws.code NOT IN ('not_needed', 'removed') AS goes_out,
       p.published_at, tz.code AS zone, x.go_live_local, x.upload_by_local,
       local_to_utc(x.go_live_local, tz.code) AS go_live_at,
       local_to_utc(x.upload_by_local, tz.code) AS upload_by
  FROM publications p
  JOIN videos v          ON v.pkid = p.video_id
  JOIN channels ch       ON ch.pkid = p.channel_id AND ch.archived_at IS NULL
  JOIN series s          ON s.pkid = v.series_id
  JOIN time_zones tz     ON tz.pkid = s.time_zone_id
  JOIN workflow_states ws ON ws.pkid = p.state_id
 CROSS JOIN LATERAL (
       SELECT v.release_local + coalesce(ch.follow_delay, INTERVAL '0') AS go_live_local,
              v.release_local + coalesce(ch.follow_delay, INTERVAL '0') - ch.upload_lead
                  AS upload_by_local) x
 WHERE p.archived_at IS NULL;

CREATE OR REPLACE VIEW planned_videos AS
SELECT v.*, tz.code AS zone, f.finish_local,
       local_to_utc(v.release_local, tz.code) AS release_at,
       local_to_utc(f.finish_local, tz.code) AS finish_at
  FROM videos v
  JOIN series s      ON s.pkid = v.series_id
  JOIN time_zones tz ON tz.pkid = s.time_zone_id
 CROSS JOIN LATERAL (
       SELECT coalesce((SELECT min(t.upload_by_local) FROM publication_times t
                         WHERE t.video_id = v.pkid AND t.goes_out), v.release_local) AS finish_local) f;

CREATE OR REPLACE VIEW shoot_need_times AS
SELECT n.pkid AS need_id, n.calendar_id, a.video_id, n.appointment_id, tz.code AS zone,
       x.due_local, local_to_utc(x.due_local, tz.code) AS due_at
  FROM shoot_needs n
  JOIN appointments a ON a.pkid = n.appointment_id
  JOIN videos v       ON v.pkid = a.video_id
  JOIN series s       ON s.pkid = v.series_id
  JOIN time_zones tz  ON tz.pkid = s.time_zone_id
 CROSS JOIN LATERAL (SELECT (a.starts_at AT TIME ZONE tz.code) + n.needed_offset AS due_local) x;

ALTER TABLE channels DROP COLUMN time_zone_id;

-- ===== The old cadences =====
DROP TABLE cadence_times;
DROP TABLE series_cadences;
DROP FUNCTION cadence_slots(INTERVAL, INTERVAL[], TIMESTAMP, INT);
DROP FUNCTION cadence_cycle_start(TIMESTAMP, INTERVAL);

-- ===== Cadences as rules =====
CREATE TABLE cadence_frequencies (
    pkid       UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    code       TEXT NOT NULL UNIQUE CHECK (code ~ '^[a-z][a-z0-9_]{0,62}$'),
    label      TEXT NOT NULL CHECK (btrim(label) <> ''),
    sort_order INT  NOT NULL,
    is_active  BOOLEAN NOT NULL DEFAULT TRUE
);
SELECT audit_attach('cadence_frequencies');
INSERT INTO cadence_frequencies (code, label, sort_order) VALUES
    ('daily', 'Daily', 10), ('weekly', 'Weekly', 20), ('monthly', 'Monthly', 30);

-- True when no value appears twice, for CHECKs on small arrays.
CREATE FUNCTION no_repeats(items INT[]) RETURNS BOOLEAN
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE AS $$
    SELECT count(*) = count(DISTINCT v) FROM unnest(items) v
$$;

-- One rule of a series, and the video template its slots start from. The rule's parts fit
-- its frequency (the CHECKs): a daily rule names no days; a weekly one names weekdays; a
-- monthly one names either weekdays with their places in the month ('the first and third
-- Wednesday') or days of the month ('the 1st and 15th'; -1 is the last). A month without a
-- named day (the 31st, a fifth Wednesday) has no release that month. Every 2 weeks or months
-- counts from the series' start. A rule is never edited: changing one archives it and adds a
-- new one, so the slots already laid out never move.
CREATE TABLE cadences (
    pkid              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id       UUID NOT NULL REFERENCES calendars(pkid),
    series_id         UUID NOT NULL,
    video_template_id UUID NOT NULL,
    rule_text         TEXT NOT NULL CHECK (btrim(rule_text) <> ''),   -- as typed
    frequency         TEXT NOT NULL REFERENCES cadence_frequencies(code),
    every             INT  NOT NULL DEFAULT 1
                      CONSTRAINT cadences_every_ok CHECK (every BETWEEN 1 AND 366),
    weekdays          INT[] NOT NULL DEFAULT '{}'
                      CONSTRAINT cadences_weekdays_ok
                      CHECK (weekdays <@ '{1,2,3,4,5,6,7}' AND no_repeats(weekdays)),
    places            INT[] NOT NULL DEFAULT '{}'
                      CONSTRAINT cadences_places_ok
                      CHECK (places <@ '{-1,1,2,3,4,5}' AND no_repeats(places)),
    month_days        INT[] NOT NULL DEFAULT '{}'
                      CONSTRAINT cadences_month_days_ok
                      CHECK (month_days <@ '{-1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31}'
                             AND no_repeats(month_days)),
    release_time      INTERVAL NOT NULL                -- clock time of day on the series' zone
                      CONSTRAINT cadences_release_time_ok
                      CHECK (release_time >= INTERVAL '0' AND release_time < INTERVAL '24 hours'),
    -- The clock, not the transaction's start, so rules added together keep their order.
    created_at        TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    archived_at       TIMESTAMPTZ,
    CONSTRAINT cadences_parts_fit CHECK (CASE frequency
        WHEN 'daily'   THEN weekdays = '{}' AND places = '{}' AND month_days = '{}'
        WHEN 'weekly'  THEN weekdays <> '{}' AND places = '{}' AND month_days = '{}'
        WHEN 'monthly' THEN (weekdays <> '{}' AND places <> '{}' AND month_days = '{}')
                         OR (weekdays = '{}' AND places = '{}' AND month_days <> '{}')
        ELSE FALSE END),
    CONSTRAINT cadences_series_on_calendar FOREIGN KEY (series_id, calendar_id)
        REFERENCES series (pkid, calendar_id),
    CONSTRAINT cadences_template_on_calendar FOREIGN KEY (video_template_id, calendar_id)
        REFERENCES video_templates (pkid, calendar_id)
);
CREATE INDEX ON cadences (series_id) WHERE archived_at IS NULL;
SELECT audit_attach('cadences');

-- The release clock times of a rule from `from_local` up to (not including) `to_local`,
-- counted from `anchor_local` for 'every 2 weeks' and the like. Pure clock arithmetic on the
-- series' clock: local_to_utc() turns each into a moment with the series' zone.
CREATE FUNCTION cadence_dates(frequency TEXT, every INT, weekdays INT[], places INT[],
                              month_days INT[], release_time INTERVAL, anchor_local TIMESTAMP,
                              from_local TIMESTAMP, to_local TIMESTAMP)
RETURNS SETOF TIMESTAMP
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE AS $$
    SELECT d + release_time
      FROM generate_series(date_trunc('day', greatest(from_local, anchor_local)) - INTERVAL '1 day',
                           to_local, INTERVAL '1 day') d
     WHERE d + release_time >= greatest(from_local, anchor_local)
       AND d + release_time < to_local
       AND CASE frequency
           WHEN 'daily' THEN
               (d::date - anchor_local::date) % every = 0
           WHEN 'weekly' THEN
               extract(isodow FROM d)::int = ANY (weekdays)
               AND ((date_trunc('week', d)::date - date_trunc('week', anchor_local)::date) / 7)
                   % every = 0
           WHEN 'monthly' THEN
               ((extract(year FROM d) * 12 + extract(month FROM d))
                 - (extract(year FROM anchor_local) * 12 + extract(month FROM anchor_local)))::int
                 % every = 0
               AND CASE WHEN month_days <> '{}' THEN
                       extract(day FROM d)::int = ANY (month_days)
                       OR (-1 = ANY (month_days) AND extract(day FROM d + INTERVAL '1 day') = 1)
                   ELSE
                       extract(isodow FROM d)::int = ANY (weekdays)
                       AND (ceil(extract(day FROM d) / 7)::int = ANY (places)
                            OR (-1 = ANY (places)
                                AND extract(month FROM d + INTERVAL '7 days') <> extract(month FROM d)))
                   END
           ELSE FALSE END
     ORDER BY 1
$$;

-- Every slot the live cadences of series `series_id` give from `from_local` up to `to_local`
-- (clock times on the series' zone), with the video template each starts from, in order.
-- `to_local` NULL means up to the series' end, or 50 years when it has none; callers that want
-- the next N add LIMIT. The rules count from the series' start. When two rules land on the
-- same clock time it is one slot, from the narrower rule (monthly over weekly over daily, then
-- the older), so "the first Monday" can take a different template from "every Monday".
CREATE FUNCTION series_slots(series_id UUID, from_local TIMESTAMP, to_local TIMESTAMP)
RETURNS TABLE (release_local TIMESTAMP, video_template_id UUID, cadence_id UUID)
LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT DISTINCT ON (r) r, c.video_template_id, c.pkid
      FROM series s
      JOIN time_zones tz ON tz.pkid = s.time_zone_id
      JOIN cadences c ON c.series_id = s.pkid AND c.archived_at IS NULL
     CROSS JOIN LATERAL cadence_dates(
           c.frequency, c.every, c.weekdays, c.places, c.month_days, c.release_time,
           s.starts_at AT TIME ZONE tz.code,
           from_local,
           least(coalesce(to_local, 'infinity'),
                 coalesce(s.ends_at AT TIME ZONE tz.code,
                          greatest(from_local, s.starts_at AT TIME ZONE tz.code) + INTERVAL '50 years'))) r
     WHERE s.pkid = series_slots.series_id
     ORDER BY r, CASE c.frequency WHEN 'monthly' THEN 0 WHEN 'weekly' THEN 1 ELSE 2 END,
              c.created_at
$$;

-- How many episodes a series' cadences plan from its start to its end; NULL when it has no end.
CREATE FUNCTION series_planned_count(series_id UUID) RETURNS BIGINT
LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT CASE WHEN s.ends_at IS NULL THEN NULL
                ELSE (SELECT count(*) FROM series_slots(s.pkid, s.starts_at AT TIME ZONE tz.code, NULL))
           END
      FROM series s JOIN time_zones tz ON tz.pkid = s.time_zone_id
     WHERE s.pkid = series_planned_count.series_id
$$;

