-- Stage 4: calendars and videos. Calendars, channels (primary or follower), the calendar and
-- channel grants and auditor calendars deferred from stage 1, series, videos, segments and
-- milestones, plus the views that work every plan date out from a video's release:
-- video_channel_times, planned_videos, calendar_entries and the first rows of
-- schedule_problems. See docs/data-model.md, "Planning around the release".
--
-- Publications, assets and series cadences come in later stages. Until publications exist
-- (stage 5), a video goes out on its primary channel and every live follower of it, so its
-- finish is the earliest upload deadline over those channels.

-- Migrations run with no signed-in user, so the audit log records the seeds as the server's.
SELECT set_config('app.request_id', gen_random_uuid()::text, true);

-- ===== Lookups =====
-- Each holds a stable code the app refers to, the label people see, an order and is_active.
-- An inactive value stays valid on rows that use it but is not offered for new ones.
CREATE TABLE platforms (
    pkid       UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    code       TEXT NOT NULL UNIQUE CHECK (code ~ '^[a-z][a-z0-9_]{0,62}$'),
    label      TEXT NOT NULL CHECK (btrim(label) <> ''),
    sort_order INT  NOT NULL,
    is_active  BOOLEAN NOT NULL DEFAULT TRUE
);
CREATE TABLE video_formats (
    pkid       UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    code       TEXT NOT NULL UNIQUE CHECK (code ~ '^[a-z][a-z0-9_]{0,62}$'),
    label      TEXT NOT NULL CHECK (btrim(label) <> ''),
    sort_order INT  NOT NULL,
    is_active  BOOLEAN NOT NULL DEFAULT TRUE
);
CREATE TABLE segment_kinds (
    pkid       UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    code       TEXT NOT NULL UNIQUE CHECK (code ~ '^[a-z][a-z0-9_]{0,62}$'),
    label      TEXT NOT NULL CHECK (btrim(label) <> ''),
    sort_order INT  NOT NULL,
    is_active  BOOLEAN NOT NULL DEFAULT TRUE
);
SELECT audit_attach('platforms');
SELECT audit_attach('video_formats');
SELECT audit_attach('segment_kinds');

INSERT INTO platforms (code, label, sort_order) VALUES
    ('youtube', 'YouTube', 10), ('facebook', 'Facebook', 20), ('other', 'Other', 90);
INSERT INTO video_formats (code, label, sort_order) VALUES
    ('long_form', 'Long-form', 10), ('short', 'Short / Reel', 20), ('live', 'Live stream', 30);
INSERT INTO segment_kinds (code, label, sort_order) VALUES
    ('cold_open', 'Cold open', 10), ('intro', 'Intro', 20), ('main', 'Main', 30),
    ('sponsor', 'Sponsor read', 40), ('cta', 'Call to action', 50), ('outro', 'Outro', 60),
    ('end_screen', 'End screen', 70), ('other', 'Other', 90);

-- ===== Calendars and channels =====
-- archived_at hides a row from normal pages. It never cascades: archiving a calendar leaves its
-- channels and videos as they are, just unreachable, and its grants give nothing.
CREATE TABLE calendars (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name        TEXT NOT NULL CHECK (btrim(name) <> ''),   -- 'Main brand', 'Client: Acme'
    description TEXT NOT NULL DEFAULT '',                  -- Markdown
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    archived_at TIMESTAMPTZ
);
CREATE UNIQUE INDEX calendars_name_unique ON calendars (lower(name)) WHERE archived_at IS NULL;

-- A channel is a primary (a series releases on it) or a follower of one primary on the same
-- calendar: a follower gets every video of that primary's series, a fixed delay after the
-- release. The delay and the upload lead both count on the primary channel's clock.
--   * follows_channel_id NULL = a primary; set = a follower, and then it has a delay (may be 0).
--   * The key (follows_channel_id, calendar_id, TRUE) -> (pkid, calendar_id, is_primary) means a
--     follower follows a primary on its own calendar, so there are no chains, and a primary
--     with followers (or with series) cannot become a follower itself.
--   * primary_channel_id is the channel's group: its own pkid for a primary, else the one it
--     follows. Videos and (stage 5) publications point at it.
CREATE TABLE channels (
    pkid               UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id        UUID NOT NULL REFERENCES calendars(pkid),
    name               TEXT NOT NULL CHECK (btrim(name) <> ''),
    platform_id        UUID NOT NULL REFERENCES platforms(pkid),
    url                TEXT CONSTRAINT channels_url_ok CHECK (url ~ '^https?://[^\s]+$'),
    time_zone_id       UUID NOT NULL REFERENCES time_zones(pkid),  -- a primary's releases are
                                                                   -- clock times in this zone
    upload_lead        INTERVAL NOT NULL DEFAULT INTERVAL '0'      -- uploaded this long before it
                       CONSTRAINT channels_upload_lead_ok CHECK (upload_lead >= INTERVAL '0'),  -- goes live here
    follows_channel_id UUID,                                       -- NULL = a primary channel
    follow_delay       INTERVAL                                    -- '1 day'; '0' = same moment
                       CONSTRAINT channels_follow_delay_ok CHECK (follow_delay >= INTERVAL '0'),
    primary_channel_id UUID NOT NULL GENERATED ALWAYS AS (coalesce(follows_channel_id, pkid)) STORED,
    is_primary         BOOLEAN NOT NULL GENERATED ALWAYS AS (follows_channel_id IS NULL) STORED,
    primary_only       BOOLEAN NOT NULL DEFAULT TRUE CHECK (primary_only),  -- the key below
    created_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
    archived_at        TIMESTAMPTZ,
    CONSTRAINT channels_follower_has_delay CHECK ((follows_channel_id IS NULL) = (follow_delay IS NULL)),
    CONSTRAINT channels_not_own_follower CHECK (follows_channel_id <> pkid),
    UNIQUE (pkid, calendar_id),
    UNIQUE (pkid, calendar_id, is_primary),   -- target: "a primary channel on this calendar"
    UNIQUE (pkid, primary_channel_id),        -- target: "a channel in this primary's group"
    CONSTRAINT channels_follows_a_primary FOREIGN KEY (follows_channel_id, calendar_id, primary_only)
        REFERENCES channels (pkid, calendar_id, is_primary)
);
CREATE UNIQUE INDEX channels_name_unique ON channels (calendar_id, lower(name)) WHERE archived_at IS NULL;
CREATE INDEX ON channels (primary_channel_id);
CREATE INDEX ON channels (follows_channel_id) WHERE follows_channel_id IS NOT NULL;
SELECT audit_attach('calendars');
-- primary_channel_id and is_primary are worked out from follows_channel_id, so they are left out.
SELECT audit_attach('channels', ARRAY['primary_channel_id', 'is_primary', 'primary_only']);

-- ===== Calendar and channel grants, auditor calendars =====
-- Separate tables, so no grant has an optional target: a grant is company-wide (stage 1), on a
-- whole calendar, or on one channel. The same role twice for the same group at the same place
-- at overlapping times is refused.
CREATE TABLE calendar_grants (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id UUID NOT NULL REFERENCES calendars(pkid),
    group_id    UUID NOT NULL REFERENCES groups(pkid),
    role_id     UUID NOT NULL REFERENCES roles(pkid),
    starts_at   TIMESTAMPTZ NOT NULL,
    ends_at     TIMESTAMPTZ,
    CONSTRAINT calendar_grants_dates_ok CHECK (ends_at IS NULL OR ends_at > starts_at),
    CONSTRAINT calendar_grants_no_overlap EXCLUDE USING gist
        (group_id WITH =, role_id WITH =, calendar_id WITH =, tstzrange(starts_at, ends_at, '[)') WITH &&)
);
CREATE INDEX ON calendar_grants (group_id);
CREATE INDEX ON calendar_grants (calendar_id);

CREATE TABLE channel_grants (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id UUID NOT NULL,              -- the channel's calendar (key below), for the audit log
    channel_id  UUID NOT NULL,
    group_id    UUID NOT NULL REFERENCES groups(pkid),
    role_id     UUID NOT NULL REFERENCES roles(pkid),
    starts_at   TIMESTAMPTZ NOT NULL,
    ends_at     TIMESTAMPTZ,
    CONSTRAINT channel_grants_dates_ok CHECK (ends_at IS NULL OR ends_at > starts_at),
    FOREIGN KEY (channel_id, calendar_id) REFERENCES channels (pkid, calendar_id) ON UPDATE CASCADE,
    CONSTRAINT channel_grants_no_overlap EXCLUDE USING gist
        (group_id WITH =, role_id WITH =, channel_id WITH =, tstzrange(starts_at, ends_at, '[)') WITH &&)
);
CREATE INDEX ON channel_grants (group_id);
CREATE INDEX ON channel_grants (channel_id);

-- An auditor views every calendar screen, and that calendar's history, on the calendars listed
-- here, and nothing on the others. The key to system_roles (pkid, role) means only an auditor
-- assignment can hold rows; access is the overlap of this row, the assignment and employment.
CREATE TABLE auditor_calendars (
    pkid           UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    system_role_id UUID NOT NULL,
    role           TEXT NOT NULL DEFAULT 'auditor' CHECK (role = 'auditor'),
    calendar_id    UUID NOT NULL REFERENCES calendars(pkid),
    starts_at      TIMESTAMPTZ NOT NULL,
    ends_at        TIMESTAMPTZ,
    CONSTRAINT auditor_calendars_dates_ok CHECK (ends_at IS NULL OR ends_at > starts_at),
    CONSTRAINT auditor_calendars_auditor_only FOREIGN KEY (system_role_id, role)
        REFERENCES system_roles (pkid, role),
    CONSTRAINT auditor_calendars_no_overlap EXCLUDE USING gist
        (system_role_id WITH =, calendar_id WITH =, tstzrange(starts_at, ends_at, '[)') WITH &&)
);
CREATE INDEX ON auditor_calendars (system_role_id);

SELECT audit_attach('calendar_grants');
SELECT audit_attach('channel_grants');
SELECT audit_attach('auditor_calendars', ARRAY['role']);

-- The audit log's calendar column now points at a real calendar.
ALTER TABLE audit_events ADD CONSTRAINT audit_events_calendar_id_fkey
    FOREIGN KEY (calendar_id) REFERENCES calendars(pkid);

-- ===== Series, videos, segments and milestones =====
-- Every video is in a series, and a series releases on one primary channel. Its calendar is the
-- channel's (key below), so a series can never release on another calendar's channel, nor on a
-- follower.
CREATE TABLE series (
    pkid               UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id        UUID NOT NULL REFERENCES calendars(pkid),
    title              TEXT NOT NULL CHECK (btrim(title) <> ''),
    description        TEXT NOT NULL DEFAULT '',               -- Markdown
    primary_channel_id UUID NOT NULL,       -- releases are planned here, in its time zone
    primary_only       BOOLEAN NOT NULL DEFAULT TRUE CHECK (primary_only),
    created_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
    archived_at        TIMESTAMPTZ,
    UNIQUE (pkid, calendar_id),
    UNIQUE (pkid, calendar_id, primary_channel_id),           -- target for the videos' copy
    CONSTRAINT series_on_a_primary FOREIGN KEY (primary_channel_id, calendar_id, primary_only)
        REFERENCES channels (pkid, calendar_id, is_primary)
);
CREATE UNIQUE INDEX series_title_unique ON series (calendar_id, lower(title)) WHERE archived_at IS NULL;
CREATE INDEX ON series (primary_channel_id);
SELECT audit_attach('series', ARRAY['primary_only']);

-- One video, one slot: release_local is its only stored plan date (T-0), the clock time it goes
-- live on the series' primary channel, in that channel's zone, so 10:00 stays 10:00 across
-- daylight saving. It is the one TIMESTAMP (not TIMESTAMPTZ) in the schema; local_to_utc()
-- below turns it into UTC. For a pitch, it is when the video would go out.
CREATE TABLE videos (
    pkid               UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id        UUID NOT NULL REFERENCES calendars(pkid),  -- decides access; always the
                       -- series' calendar (key below), so children check "same calendar" in one key
    series_id          UUID NOT NULL REFERENCES series(pkid),
    primary_channel_id UUID NOT NULL,       -- copy of the series' primary channel
    episode_number     INT CONSTRAINT videos_episode_number_ok CHECK (episode_number > 0),
    working_title      TEXT NOT NULL CHECK (btrim(working_title) <> ''),
    format_id          UUID NOT NULL REFERENCES video_formats(pkid),
    workflow_id        UUID NOT NULL REFERENCES workflows(pkid),
    workflow_kind      TEXT NOT NULL DEFAULT 'video' CHECK (workflow_kind = 'video'),
    state_id           UUID NOT NULL REFERENCES workflow_states(pkid),
    brief              TEXT NOT NULL DEFAULT '',   -- Markdown; a pitch is a video in Pitch
    script             TEXT NOT NULL DEFAULT '',   -- Markdown
    release_local      TIMESTAMP NOT NULL,
    created_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
    archived_at        TIMESTAMPTZ,
    UNIQUE (pkid, calendar_id),
    UNIQUE (pkid, calendar_id, primary_channel_id),           -- target for publications (stage 5)
    CONSTRAINT videos_series_on_calendar FOREIGN KEY (series_id, calendar_id, primary_channel_id)
        REFERENCES series (pkid, calendar_id, primary_channel_id) ON UPDATE CASCADE,
    FOREIGN KEY (workflow_id, workflow_kind) REFERENCES workflows (pkid, kind),
    FOREIGN KEY (workflow_id, state_id) REFERENCES workflow_state_usage (workflow_id, state_id)
);
CREATE UNIQUE INDEX videos_episode_unique ON videos (series_id, episode_number)
    WHERE archived_at IS NULL AND episode_number IS NOT NULL;   -- no two episode 5s in a series
CREATE INDEX ON videos (calendar_id, state_id) WHERE archived_at IS NULL;
CREATE INDEX ON videos (calendar_id, release_local) WHERE archived_at IS NULL;
CREATE INDEX ON videos (series_id);
SELECT audit_attach('videos');
SELECT workflow_attach('videos', 'video');

-- The rundown: a video's parts, in order. Positions are unique among live segments; the check
-- waits for commit, so a reorder can swap two rows.
CREATE TABLE segments (
    pkid            UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id     UUID NOT NULL REFERENCES calendars(pkid),  -- always the video's (key below)
    video_id        UUID NOT NULL REFERENCES videos(pkid),
    position        INT  NOT NULL CONSTRAINT segments_position_ok CHECK (position > 0),
    kind_id         UUID NOT NULL REFERENCES segment_kinds(pkid),
    title           TEXT NOT NULL CHECK (btrim(title) <> ''),
    script          TEXT NOT NULL DEFAULT '',                  -- Markdown
    planned_seconds INT CONSTRAINT segments_planned_seconds_ok CHECK (planned_seconds >= 0),
    project_url     TEXT,                  -- its editor project, e.g. a .kdenlive file
    workflow_id     UUID NOT NULL REFERENCES workflows(pkid),
    workflow_kind   TEXT NOT NULL DEFAULT 'segment' CHECK (workflow_kind = 'segment'),
    state_id        UUID NOT NULL REFERENCES workflow_states(pkid),
    archived_at     TIMESTAMPTZ,
    UNIQUE (pkid, calendar_id),
    CONSTRAINT segments_video_on_calendar FOREIGN KEY (video_id, calendar_id)
        REFERENCES videos (pkid, calendar_id),
    FOREIGN KEY (workflow_id, workflow_kind) REFERENCES workflows (pkid, kind),
    FOREIGN KEY (workflow_id, state_id) REFERENCES workflow_state_usage (workflow_id, state_id),
    CONSTRAINT segments_position_unique EXCLUDE USING gist (video_id WITH =, position WITH =)
        WHERE (archived_at IS NULL) DEFERRABLE INITIALLY DEFERRED
);
CREATE INDEX ON segments (video_id) WHERE archived_at IS NULL;
SELECT audit_attach('segments');
SELECT workflow_attach('segments', 'segment');

-- A milestone counts back from the video's finish: "Script locked, 10 days before". Its date is
-- never stored, so moving the release moves it. done_at is what actually happened.
CREATE TABLE milestones (
    pkid          UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id   UUID NOT NULL REFERENCES calendars(pkid),    -- always the video's (key below)
    video_id      UUID NOT NULL,
    name          TEXT NOT NULL CHECK (btrim(name) <> ''),     -- 'Shoot day', 'Picture lock'
    before_finish INTERVAL NOT NULL
                  CONSTRAINT milestones_before_finish_ok CHECK (before_finish >= INTERVAL '0'),
    done_at       TIMESTAMPTZ,
    archived_at   TIMESTAMPTZ,
    CONSTRAINT milestones_video_on_calendar FOREIGN KEY (video_id, calendar_id)
        REFERENCES videos (pkid, calendar_id)
);
CREATE UNIQUE INDEX milestones_name_unique ON milestones (video_id, lower(name)) WHERE archived_at IS NULL;
CREATE INDEX ON milestones (video_id) WHERE archived_at IS NULL;
SELECT audit_attach('milestones');

-- ===== Release times =====
-- A clock time in a zone, as a moment, the way iCalendar (RFC 5545) reads it:
--   * a clock time that never happens (clocks spring forward over it) uses the offset from
--     before the jump, so 02:30 on the spring-forward night in Toronto is 03:30 EDT;
--   * a clock time that happens twice (clocks fall back) is the first of the two, so 01:30 on
--     the fall-back night in Toronto is 01:30 EDT.
-- Postgres's own AT TIME ZONE agrees on the first and picks the second of the two on the other,
-- so this tries the offset from a day earlier and keeps it when it reads back as the same clock
-- time and comes first.
CREATE FUNCTION local_to_utc(local_time TIMESTAMP, zone TEXT) RETURNS TIMESTAMPTZ
LANGUAGE sql STABLE STRICT PARALLEL SAFE AS $$
    SELECT CASE WHEN (earlier AT TIME ZONE zone) = local_time AND earlier < pg THEN earlier ELSE pg END
      FROM (SELECT local_time AT TIME ZONE zone AS pg) p
     CROSS JOIN LATERAL (
           SELECT (local_time - (((pg - INTERVAL '1 day') AT TIME ZONE zone)
                                 - ((pg - INTERVAL '1 day') AT TIME ZONE 'UTC'))) AT TIME ZONE 'UTC'
                  AS earlier) e
$$;

-- Each channel a video goes to, and when. Until publications exist (stage 5) that is its primary
-- and every live follower of it. A channel goes live at the release plus its delay (none for
-- the primary), and the video must be uploaded there its upload lead before that. Both are
-- counted on the primary channel's clock (the *_local columns), then turned into UTC with its
-- zone, so "a day later" keeps its clock time across a clock change (23 or 25 hours) and no
-- follower goes live before its primary. Nothing here is stored.
CREATE VIEW video_channel_times AS
SELECT v.pkid AS video_id, v.calendar_id, ch.pkid AS channel_id, ch.name AS channel, ch.is_primary,
       tz.code AS zone, x.go_live_local, x.upload_by_local,
       local_to_utc(x.go_live_local, tz.code) AS go_live_at,
       local_to_utc(x.upload_by_local, tz.code) AS upload_by
  FROM videos v
  JOIN channels pc   ON pc.pkid = v.primary_channel_id
  JOIN time_zones tz ON tz.pkid = pc.time_zone_id
  JOIN channels ch   ON ch.primary_channel_id = v.primary_channel_id AND ch.archived_at IS NULL
 CROSS JOIN LATERAL (
       SELECT v.release_local + coalesce(ch.follow_delay, INTERVAL '0') AS go_live_local,
              v.release_local + coalesce(ch.follow_delay, INTERVAL '0') - ch.upload_lead
                  AS upload_by_local) x;

-- A video with its release in UTC and its finish: the earliest upload deadline over the
-- channels it goes to (the release itself when none is live). Every T-minus (milestones, stage
-- deadlines) counts back from the finish on the primary channel's clock too, from finish_local,
-- so "10 days before" keeps its clock time across a clock change.
CREATE VIEW planned_videos AS
SELECT v.*, tz.code AS zone, f.finish_local,
       local_to_utc(v.release_local, tz.code) AS release_at,
       local_to_utc(f.finish_local, tz.code) AS finish_at
  FROM videos v
  JOIN channels pc   ON pc.pkid = v.primary_channel_id
  JOIN time_zones tz ON tz.pkid = pc.time_zone_id
 CROSS JOIN LATERAL (
       SELECT coalesce((SELECT min(t.upload_by_local) FROM video_channel_times t
                         WHERE t.video_id = v.pkid), v.release_local) AS finish_local) f;

-- ===== Calendar dates, worked out from each video's release =====
-- Everything on the calendar comes from videos.release_local, so it always agrees with it.
-- Done moments are facts and are shown beside their due dates.
CREATE VIEW calendar_entries AS
SELECT v.calendar_id, v.pkid AS video_id, 'finish'::text AS kind, NULL::uuid AS item_id,
       v.working_title AS label, v.finish_at AS due_at, NULL::timestamptz AS done_at
  FROM planned_videos v
 WHERE v.archived_at IS NULL
UNION ALL
SELECT t.calendar_id, t.video_id, 'go_live', t.channel_id, t.channel, t.go_live_at, NULL
  FROM video_channel_times t JOIN videos v ON v.pkid = t.video_id
 WHERE v.archived_at IS NULL
UNION ALL
-- Upload deadlines, where a channel needs the video before it goes live.
SELECT t.calendar_id, t.video_id, 'upload', t.channel_id, t.channel, t.upload_by, NULL
  FROM video_channel_times t JOIN videos v ON v.pkid = t.video_id
 WHERE v.archived_at IS NULL AND t.upload_by < t.go_live_at
UNION ALL
SELECT v.calendar_id, v.pkid, 'milestone', m.pkid, m.name,
       local_to_utc(v.finish_local - m.before_finish, v.zone), m.done_at
  FROM milestones m JOIN planned_videos v ON v.pkid = m.video_id
 WHERE m.archived_at IS NULL AND v.archived_at IS NULL
UNION ALL
-- Stage deadlines: the current stage and every later one that has a T-minus.
SELECT v.calendar_id, v.pkid, 'stage', nxt.state_id, coalesce(nxt.label, ws.label),
       local_to_utc(v.finish_local - nxt.due_before, v.zone), NULL
  FROM planned_videos v
  JOIN workflow_state_usage cur ON cur.workflow_id = v.workflow_id AND cur.state_id = v.state_id
  JOIN workflow_state_usage nxt ON nxt.workflow_id = v.workflow_id AND nxt.sort_order >= cur.sort_order
                               AND nxt.due_before IS NOT NULL
  JOIN workflow_states ws ON ws.pkid = nxt.state_id
 WHERE v.archived_at IS NULL;

-- ===== Schedule problems: the conflicts report =====
-- What needs a person's attention. Stage 4 brings the video rows: an overdue milestone and a
-- video still in a stage whose deadline has passed. Later stages add their own rows. A row is a
-- warning from 3 days (72 hours) before its moment (guess) and a problem once the moment has
-- passed. The report sorts problems first, then by time.
CREATE VIEW schedule_problems AS
SELECT x.*, CASE WHEN x.at <= now() THEN 'problem' ELSE 'warning' END AS severity
  FROM (
SELECT e.calendar_id, e.video_id, 'milestone_due'::text AS problem, e.item_id, e.label, e.due_at AS at
  FROM calendar_entries e
 WHERE e.kind = 'milestone' AND e.done_at IS NULL AND e.due_at < now() + INTERVAL '72 hours'
UNION ALL
SELECT v.calendar_id, v.pkid, 'stage_due', cur.state_id, coalesce(cur.label, ws.label), d.at
  FROM planned_videos v
  JOIN workflow_state_usage cur ON cur.workflow_id = v.workflow_id AND cur.state_id = v.state_id
  JOIN workflow_states ws ON ws.pkid = cur.state_id
 CROSS JOIN LATERAL (SELECT local_to_utc(v.finish_local - cur.due_before, v.zone) AS at) d
 WHERE v.archived_at IS NULL AND d.at < now() + INTERVAL '72 hours'
) x;

-- ===== Effective access, with calendar and channel grants and auditors =====
-- Same columns as stage 1, so the Rust access check is unchanged. Archived groups, roles,
-- permission rows, calendars and channels give nothing.
CREATE OR REPLACE VIEW effective_access AS
SELECT sr.user_id, NULL::uuid AS calendar_id, NULL::uuid AS channel_id, s.code AS screen,
       TRUE AS can_insert, TRUE AS can_modify, TRUE AS can_delete,
       tstzrange(sr.starts_at, sr.ends_at, '[)') * u.employment AS valid
  FROM system_roles sr
  JOIN users u              ON u.pkid = sr.user_id
  CROSS JOIN screens s                                 -- admins: every screen, everywhere
 WHERE sr.role = 'admin'
UNION ALL
SELECT sr.user_id, ac.calendar_id, NULL, s.code, FALSE, FALSE, FALSE,
       tstzrange(ac.starts_at, ac.ends_at, '[)') * tstzrange(sr.starts_at, sr.ends_at, '[)')
         * u.employment
  FROM auditor_calendars ac                            -- auditors: view only, on their calendars
  JOIN system_roles sr      ON sr.pkid = ac.system_role_id
  JOIN calendars cal        ON cal.pkid = ac.calendar_id  AND cal.archived_at IS NULL
  JOIN users u              ON u.pkid = sr.user_id
  JOIN screens s            ON NOT s.is_company_wide
UNION ALL
SELECT gm.user_id, NULL, NULL, s.code, rp.can_insert, rp.can_modify, rp.can_delete,
       tstzrange(gm.starts_at, gm.ends_at, '[)') * tstzrange(g.starts_at, g.ends_at, '[)')
         * u.employment
  FROM company_grants g
  JOIN groups gr            ON gr.pkid = g.group_id       AND gr.archived_at IS NULL
  JOIN group_members gm     ON gm.group_id = g.group_id
  JOIN roles r              ON r.pkid = g.role_id         AND r.archived_at IS NULL
  JOIN users u              ON u.pkid = gm.user_id
  JOIN role_permissions rp  ON rp.role_id = g.role_id     AND rp.archived_at IS NULL
  JOIN screens s            ON s.pkid = rp.screen_id
UNION ALL
SELECT gm.user_id, g.calendar_id, NULL, s.code, rp.can_insert, rp.can_modify, rp.can_delete,
       tstzrange(gm.starts_at, gm.ends_at, '[)') * tstzrange(g.starts_at, g.ends_at, '[)')
         * u.employment
  FROM calendar_grants g
  JOIN groups gr            ON gr.pkid = g.group_id       AND gr.archived_at IS NULL
  JOIN group_members gm     ON gm.group_id = g.group_id
  JOIN roles r              ON r.pkid = g.role_id         AND r.archived_at IS NULL
  JOIN calendars cal        ON cal.pkid = g.calendar_id   AND cal.archived_at IS NULL
  JOIN users u              ON u.pkid = gm.user_id
  JOIN role_permissions rp  ON rp.role_id = g.role_id     AND rp.archived_at IS NULL
  JOIN screens s            ON s.pkid = rp.screen_id      AND NOT s.is_company_wide
UNION ALL
SELECT gm.user_id, g.calendar_id, g.channel_id, s.code, rp.can_insert, rp.can_modify, rp.can_delete,
       tstzrange(gm.starts_at, gm.ends_at, '[)') * tstzrange(g.starts_at, g.ends_at, '[)')
         * u.employment
  FROM channel_grants g
  JOIN groups gr            ON gr.pkid = g.group_id       AND gr.archived_at IS NULL
  JOIN group_members gm     ON gm.group_id = g.group_id
  JOIN roles r              ON r.pkid = g.role_id         AND r.archived_at IS NULL
  JOIN calendars cal        ON cal.pkid = g.calendar_id   AND cal.archived_at IS NULL
  JOIN channels ch          ON ch.pkid = g.channel_id     AND ch.archived_at IS NULL
  JOIN users u              ON u.pkid = gm.user_id
  JOIN role_permissions rp  ON rp.role_id = g.role_id     AND rp.archived_at IS NULL
  JOIN screens s            ON s.pkid = rp.screen_id      AND NOT s.is_company_wide;

-- ===== The new screens' lists =====
INSERT INTO lists (code, label) VALUES
    ('calendars', 'Calendars'),
    ('channels', 'Channels'),
    ('calendar_grants', 'Calendar grants'),
    ('channel_grants', 'Channel grants'),
    ('auditor_calendars', 'Auditor calendars'),
    ('series', 'Series'),
    ('videos', 'Videos'),
    ('segments', 'Rundown'),
    ('milestones', 'Milestones'),
    ('schedule_problems', 'Problems');
