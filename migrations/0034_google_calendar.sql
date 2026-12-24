-- Google Calendar sync (docs/google-calendar.md). The app is in charge: it puts shoots,
-- releases and deadlines on Google calendars as they change, and reads the calendars back now
-- and then. A shoot moved or edited in Google changes here too, when its Google calendar takes
-- changes; everything else changed there is put back. Deleting a shoot in Google, a change that
-- doesn't fit, and a new event in Google wait for a person.
--
-- The key to the Google account is a file on the server (GOOGLE_SERVICE_ACCOUNT_FILE), never
-- in the database.

SELECT set_config('app.request_id', gen_random_uuid()::text, true);

-- ===== The Calendar sync screen =====
-- View: how the sync is doing and what waits for a person. Modify: read Google now, and answer
-- (which also needs the Appointments permission for what the answer does).
INSERT INTO screens (code, label, sort_order, is_company_wide)
VALUES ('calendar_sync', 'Calendar sync', 72, FALSE);

INSERT INTO role_permissions (role_id, screen_id, can_insert, can_modify, can_delete)
SELECT r.pkid, s.pkid, FALSE, x.can_modify, FALSE
  FROM (VALUES ('Producer', TRUE), ('Production coordinator', TRUE), ('Camera operator', TRUE),
               ('Talent coordinator', TRUE), ('Viewer', FALSE)) AS x (role, can_modify)
  JOIN roles r   ON r.name = x.role AND r.archived_at IS NULL
  JOIN screens s ON s.code = 'calendar_sync';

-- ===== How often Google is read =====
ALTER TABLE app_settings
    ADD COLUMN google_pull_minutes INT DEFAULT 60      -- NULL = only when someone presses the button
        CONSTRAINT app_settings_google_pull_minutes_ok CHECK (google_pull_minutes BETWEEN 5 AND 10080);

-- ===== What can go to Google =====
-- The kinds of calendar_entries, in the groups an admin sends somewhere.
CREATE TABLE google_entry_groups (
    pkid       UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    code       TEXT NOT NULL UNIQUE,
    label      TEXT NOT NULL,
    sort_order INT  NOT NULL
);
INSERT INTO google_entry_groups (code, label, sort_order) VALUES
    ('shoots',    'Shoots and other appointments', 10),
    ('releases',  'Releases (go-live times)', 20),
    ('deadlines', 'Deadlines: finish, upload by and milestones', 30),
    ('stages',    'Stage and shoot need deadlines', 40);
SELECT audit_attach('google_entry_groups');

CREATE TABLE google_entry_kinds (
    pkid     UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    kind     TEXT NOT NULL UNIQUE,                     -- as in calendar_entries
    group_id UUID NOT NULL REFERENCES google_entry_groups(pkid)
);
INSERT INTO google_entry_kinds (kind, group_id)
SELECT x.kind, g.pkid
  FROM (VALUES ('appointment', 'shoots'), ('go_live', 'releases'), ('finish', 'deadlines'),
               ('upload', 'deadlines'), ('milestone', 'deadlines'), ('stage', 'stages'),
               ('shoot_need', 'stages')) AS x (kind, code)
  JOIN google_entry_groups g ON g.code = x.code;
SELECT audit_attach('google_entry_kinds');

-- ===== Google calendars =====
CREATE TABLE google_calendars (
    pkid           UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name           TEXT NOT NULL CHECK (btrim(name) <> ''),
    address        TEXT NOT NULL CONSTRAINT google_calendars_address_ok   -- Google's "Calendar ID"
                   CHECK (address ~ '^[^[:space:]/@]+@[^[:space:]/@]+$' AND length(address) <= 300),
    takes_changes  BOOLEAN NOT NULL DEFAULT TRUE,      -- FALSE = publish only: changes are put back
    archived_at    TIMESTAMPTZ,
    -- Bookkeeping, left out of the audit log.
    sync_token     TEXT,                               -- where the last read of it ended
    last_tried_at  TIMESTAMPTZ,
    last_pulled_at TIMESTAMPTZ,
    last_error     TEXT,
    UNIQUE (pkid, address)
);
CREATE UNIQUE INDEX google_calendars_address_unique ON google_calendars (lower(address))
    WHERE archived_at IS NULL;
SELECT audit_attach('google_calendars',
                    ARRAY['sync_token', 'last_tried_at', 'last_pulled_at', 'last_error']);

-- Which Google calendar each group of a calendar's entries goes to. Any number of routes can
-- share one Google calendar. A group with no route stays out of Google.
CREATE TABLE google_routes (
    pkid               UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id        UUID NOT NULL REFERENCES calendars(pkid),
    group_id           UUID NOT NULL REFERENCES google_entry_groups(pkid),
    google_calendar_id UUID NOT NULL REFERENCES google_calendars(pkid),
    archived_at        TIMESTAMPTZ
);
CREATE UNIQUE INDEX google_routes_unique ON google_routes (calendar_id, group_id)
    WHERE archived_at IS NULL;
SELECT audit_attach('google_routes');

-- ===== What the app has on Google =====
-- One live row per calendar entry on Google. Each names the one thing it shows with a real key;
-- a stage or shoot need deadline also names the stage.
CREATE TABLE google_events (
    pkid               UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    google_calendar_id UUID NOT NULL,
    address            TEXT NOT NULL,                   -- the Google calendar's (key below)
    event_id           TEXT NOT NULL CHECK (event_id <> ''),   -- Google's id for it
    calendar_id        UUID NOT NULL REFERENCES calendars(pkid),
    kind               TEXT NOT NULL REFERENCES google_entry_kinds(kind),
    video_id           UUID REFERENCES videos(pkid),
    publication_id     UUID REFERENCES publications(pkid),
    milestone_id       UUID REFERENCES milestones(pkid),
    appointment_id     UUID,
    shoot_need_id      UUID REFERENCES shoot_needs(pkid),
    state_id           UUID REFERENCES workflow_states(pkid),
    entry_key          TEXT NOT NULL GENERATED ALWAYS AS (      -- as in google_entries
        kind || ':' || coalesce(video_id, publication_id, milestone_id, appointment_id,
                                shoot_need_id)::text || ':' || coalesce(state_id::text, '')) STORED,
    archived_at        TIMESTAMPTZ,                     -- taken off Google
    -- Bookkeeping, left out of the audit log.
    etag               TEXT,                            -- Google's version of it; NULL = not there yet
    pushed             JSONB,                           -- what the app last sent; NULL = send again
    google             JSONB,                           -- what Google last had
    gone_at            TIMESTAMPTZ,                     -- deleted in Google; a person decides
    push_error         TEXT,
    CONSTRAINT google_events_one_subject CHECK (
        num_nonnulls(video_id, publication_id, milestone_id, appointment_id, shoot_need_id) = 1
        AND (video_id IS NOT NULL)       = (kind IN ('finish', 'stage'))
        AND (publication_id IS NOT NULL) = (kind IN ('go_live', 'upload'))
        AND (milestone_id IS NOT NULL)   = (kind = 'milestone')
        AND (appointment_id IS NOT NULL) = (kind = 'appointment')
        AND (shoot_need_id IS NOT NULL)  = (kind = 'shoot_need')
        AND (state_id IS NOT NULL)       = (kind IN ('stage', 'shoot_need'))),
    -- No ON UPDATE: a Google calendar with events on it can't be pointed somewhere else, which
    -- would lose track of them.
    CONSTRAINT google_events_on_google_calendar FOREIGN KEY (google_calendar_id, address)
        REFERENCES google_calendars (pkid, address),
    CONSTRAINT google_events_gone_is_appointment CHECK (gone_at IS NULL OR kind = 'appointment'),
    CONSTRAINT google_events_appointment_on_calendar FOREIGN KEY (appointment_id, calendar_id)
        REFERENCES appointments (pkid, calendar_id),
    UNIQUE (google_calendar_id, event_id),
    UNIQUE (pkid, calendar_id, kind)
);
CREATE UNIQUE INDEX google_events_once ON google_events (entry_key) WHERE archived_at IS NULL;
SELECT audit_attach('google_events',
                    ARRAY['entry_key', 'etag', 'pushed', 'google', 'gone_at', 'push_error']);

-- ===== Waiting for a person =====
-- Something done in Google to a shoot's event that the app didn't just take: it was deleted, the
-- change doesn't fit the rules (refused), or both sides changed it and the app's version was
-- kept (conflict). The columns hold what Google wanted; NULL = no change to that.
CREATE TABLE google_questions (
    pkid            UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id     UUID NOT NULL,
    google_event_id UUID NOT NULL,
    event_kind      TEXT NOT NULL DEFAULT 'appointment' CHECK (event_kind = 'appointment'),
    question        TEXT NOT NULL CHECK (question IN ('deleted', 'refused', 'conflict')),
    reason          TEXT NOT NULL DEFAULT '',          -- why it was refused, in words
    name            TEXT CHECK (btrim(name) <> ''),
    starts_at       TIMESTAMPTZ,
    ends_at         TIMESTAMPTZ,
    location        TEXT,                              -- '' = emptied
    notes           TEXT,
    asked_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
    answered_at     TIMESTAMPTZ,
    accepted        BOOLEAN,                           -- did as Google wanted; FALSE = kept the app's
    CONSTRAINT google_questions_answer CHECK ((answered_at IS NULL) = (accepted IS NULL)),
    CONSTRAINT google_questions_times CHECK ((starts_at IS NULL) = (ends_at IS NULL)),
    CONSTRAINT google_questions_deleted_or_changed CHECK (
        (question = 'deleted') = (num_nonnulls(name, starts_at, location, notes) = 0)),
    FOREIGN KEY (google_event_id, calendar_id, event_kind)
        REFERENCES google_events (pkid, calendar_id, kind)
);
CREATE UNIQUE INDEX google_questions_one_open ON google_questions (google_event_id)
    WHERE answered_at IS NULL;
SELECT audit_attach('google_questions', ARRAY['event_kind']);

-- A new event in Google whose title starts with "Shoot:" or "Appointment:". A person picks its
-- video and it becomes an appointment, or dismisses it.
CREATE TABLE google_finds (
    pkid               UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    google_calendar_id UUID NOT NULL REFERENCES google_calendars(pkid),
    event_id           TEXT NOT NULL,
    etag               TEXT NOT NULL,                       -- Google's version of it when read
    name               TEXT NOT NULL CHECK (btrim(name) <> ''),
    starts_at          TIMESTAMPTZ NOT NULL,
    ends_at            TIMESTAMPTZ NOT NULL,
    location           TEXT NOT NULL DEFAULT '',
    notes              TEXT NOT NULL DEFAULT '',
    video_id           UUID REFERENCES videos(pkid),        -- the guess, when one video fits best
    found_at           TIMESTAMPTZ NOT NULL DEFAULT now(),
    decided_at         TIMESTAMPTZ,
    appointment_id     UUID UNIQUE REFERENCES appointments(pkid),   -- what it became; NULL = dismissed
    CONSTRAINT google_finds_times CHECK (ends_at >= starts_at),
    CONSTRAINT google_finds_decided CHECK (appointment_id IS NULL OR decided_at IS NOT NULL),
    UNIQUE (google_calendar_id, event_id)
);
SELECT audit_attach('google_finds', ARRAY['etag']);

-- ===== What should be on Google =====
-- Every calendar entry with a key that names it for good, whatever its time. A shoot need has
-- one entry per stage still ahead, so calendar_entries now says which stage each is for.
CREATE OR REPLACE VIEW calendar_entries AS
SELECT v.calendar_id, v.pkid AS video_id, 'finish'::text AS kind, NULL::uuid AS item_id,
       v.working_title AS label, v.finish_at AS due_at, NULL::timestamptz AS done_at,
       NULL::uuid AS state_id
  FROM planned_videos v
 WHERE v.archived_at IS NULL
UNION ALL
SELECT t.calendar_id, t.video_id, 'go_live', t.publication_id, t.channel, t.go_live_at,
       t.published_at, NULL
  FROM publication_times t JOIN videos v ON v.pkid = t.video_id
 WHERE v.archived_at IS NULL AND t.goes_out
UNION ALL
SELECT t.calendar_id, t.video_id, 'upload', t.publication_id, t.channel, t.upload_by, NULL, NULL
  FROM publication_times t JOIN videos v ON v.pkid = t.video_id
 WHERE v.archived_at IS NULL AND t.goes_out AND t.upload_by < t.go_live_at
UNION ALL
SELECT v.calendar_id, v.pkid, 'milestone', m.pkid, m.name,
       local_to_utc(v.finish_local - m.before_finish, v.zone), m.done_at, NULL
  FROM milestones m JOIN planned_videos v ON v.pkid = m.video_id
 WHERE m.archived_at IS NULL AND v.archived_at IS NULL
UNION ALL
SELECT v.calendar_id, v.pkid, 'stage', nxt.state_id, coalesce(nxt.label, ws.label),
       local_to_utc(v.finish_local - nxt.due_before, v.zone), NULL, nxt.state_id
  FROM planned_videos v
  JOIN workflow_state_usage cur ON cur.workflow_id = v.workflow_id AND cur.state_id = v.state_id
  JOIN workflow_state_usage nxt ON nxt.workflow_id = v.workflow_id AND nxt.sort_order >= cur.sort_order
                               AND nxt.due_before IS NOT NULL
  JOIN workflow_states ws ON ws.pkid = nxt.state_id
 WHERE v.archived_at IS NULL
UNION ALL
SELECT a.calendar_id, a.video_id, 'appointment', a.pkid, a.name, a.starts_at, a.done_at, NULL
  FROM appointments a JOIN videos v ON v.pkid = a.video_id AND v.archived_at IS NULL
 WHERE a.archived_at IS NULL
UNION ALL
SELECT n.calendar_id, t.video_id, 'shoot_need', n.pkid, n.name || ': ' || coalesce(nxt.label, ws.label),
       local_to_utc(t.due_local - nxt.due_before, t.zone), NULL, nxt.state_id
  FROM shoot_needs n
  JOIN shoot_need_times t ON t.need_id = n.pkid
  JOIN appointments a ON a.pkid = n.appointment_id AND a.archived_at IS NULL
  JOIN videos v ON v.pkid = a.video_id AND v.archived_at IS NULL
  JOIN workflow_state_usage cur ON cur.workflow_id = n.workflow_id AND cur.state_id = n.state_id
  JOIN workflow_state_usage nxt ON nxt.workflow_id = n.workflow_id AND nxt.sort_order >= cur.sort_order
                               AND nxt.due_before IS NOT NULL
  JOIN workflow_states ws ON ws.pkid = nxt.state_id
 WHERE n.archived_at IS NULL;

CREATE VIEW google_entries AS
SELECT r.google_calendar_id, e.calendar_id, e.video_id, e.kind, x.subject_id, e.state_id,
       e.kind || ':' || x.subject_id::text || ':' || coalesce(e.state_id::text, '') AS entry_key,
       e.label, e.due_at, e.done_at, v.working_title, v.episode_number, s.title AS series
  FROM calendar_entries e
  JOIN google_entry_kinds k ON k.kind = e.kind
  JOIN google_routes r      ON r.calendar_id = e.calendar_id AND r.group_id = k.group_id
                           AND r.archived_at IS NULL
  JOIN google_calendars g   ON g.pkid = r.google_calendar_id AND g.archived_at IS NULL
  JOIN videos v             ON v.pkid = e.video_id
  JOIN series s             ON s.pkid = v.series_id AND s.archived_at IS NULL
  JOIN calendars c          ON c.pkid = e.calendar_id AND c.archived_at IS NULL
 CROSS JOIN LATERAL (SELECT CASE WHEN e.kind IN ('finish', 'stage') THEN e.video_id
                                 ELSE e.item_id END AS subject_id) x;

-- ===== Something changed =====
-- Every change writes the audit log, so one trigger there tells the sync to compare what should
-- be on Google with what is, whichever screen or table the change came through.
CREATE FUNCTION announce_change() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    PERFORM pg_notify('mcm_changed', '');
    RETURN NULL;
END $$;
CREATE TRIGGER announce_change AFTER INSERT ON audit_events
    FOR EACH STATEMENT EXECUTE FUNCTION announce_change();
