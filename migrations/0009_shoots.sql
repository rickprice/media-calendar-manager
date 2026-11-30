-- Stage 6: shoots. Appointments (shoots, studio slots, interviews) under a video; the rooms
-- and studios they book; crews of people; who is booked on each, with no double booking; the
-- needs each shoot has (food, rentals, permits and the rest), each running a workflow whose
-- stages count back from when the need is due; the vendor list; talent, talent booked on each
-- shoot and their signed talent releases, which join the clearances in video_releases and so
-- in the publish check. See docs/data-model.md, "Appointments, crews and problems" and
-- "Talent and releases".

-- Migrations run with no signed-in user, so the audit log records the seeds as the server's.
SELECT set_config('app.request_id', gen_random_uuid()::text, true);

-- ===== Appointments =====
-- Something that happens at a fixed time and does not move with the release. It still has a
-- T-minus: it must be over by the video's finish minus needed_before (a shoot needed 10 days
-- before finish, so editing has time); schedule_problems flags one that ends later.
--   * period and is_live are worked out from the row and copied onto every booking and need
--     (the composite key below, ON UPDATE CASCADE), so the rules on those tables see the
--     appointment's real time: moving it into a clash is refused, archiving it frees everyone.
--   * The key through the calendar means an appointment is only ever on its video's calendar.
CREATE TABLE appointments (
    pkid          UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id   UUID NOT NULL REFERENCES calendars(pkid),   -- always the video's (key below)
    video_id      UUID NOT NULL,
    name          TEXT NOT NULL CHECK (btrim(name) <> ''),    -- 'Shoot with guest', 'Studio B'
    starts_at     TIMESTAMPTZ NOT NULL,
    ends_at       TIMESTAMPTZ NOT NULL,
    location      TEXT CONSTRAINT appointments_location_ok CHECK (btrim(location) <> ''),
                                                -- free text; a location hosts any number at once
    notes         TEXT NOT NULL DEFAULT '',     -- Markdown: call times, parking, the plan
    needed_before INTERVAL NOT NULL DEFAULT INTERVAL '0'
                  CONSTRAINT appointments_needed_before_ok CHECK (needed_before >= INTERVAL '0'),
    done_at       TIMESTAMPTZ,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    archived_at   TIMESTAMPTZ,
    -- greatest() keeps a backwards range from failing before the CHECK below can refuse it.
    period        TSTZRANGE NOT NULL
                  GENERATED ALWAYS AS (tstzrange(starts_at, greatest(starts_at, ends_at), '[)')) STORED,
    is_live       BOOLEAN NOT NULL GENERATED ALWAYS AS (archived_at IS NULL) STORED,
    CONSTRAINT appointments_ends_after_start CHECK (ends_at > starts_at),
    CONSTRAINT appointments_done_after_start CHECK (done_at >= starts_at),
    CONSTRAINT appointments_video_on_calendar FOREIGN KEY (video_id, calendar_id)
        REFERENCES videos (pkid, calendar_id),
    UNIQUE (pkid, calendar_id),
    UNIQUE (pkid, calendar_id, period, is_live)   -- copied onto each booking and need
);
CREATE INDEX ON appointments (video_id) WHERE archived_at IS NULL;
CREATE INDEX ON appointments (calendar_id, starts_at) WHERE archived_at IS NULL;
SELECT audit_attach('appointments', ARRAY['period', 'is_live']);

-- ===== Rooms and studios =====
-- Places the company owns that can only be in one time slot at a time. Company-wide, because a
-- studio can serve several calendars. A location is not a resource: it is free text on the
-- appointment, and can host several shoots at once.
CREATE TABLE resources (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name        TEXT NOT NULL CHECK (btrim(name) <> ''),   -- 'Studio 2', 'Edit suite'
    notes       TEXT NOT NULL DEFAULT '',                  -- Markdown
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    archived_at TIMESTAMPTZ
);
CREATE UNIQUE INDEX resources_name_unique ON resources (lower(name)) WHERE archived_at IS NULL;
SELECT audit_attach('resources');

-- Which rooms an appointment books. Each booking copies its appointment's time and live flag,
-- so one exclusion constraint refuses a room booked twice at overlapping times, including
-- moving an appointment into a clash. Archiving the appointment or the booking frees the room.
CREATE TABLE appointment_resources (
    pkid             UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id      UUID NOT NULL,                        -- the appointment's (key below)
    appointment_id   UUID NOT NULL,
    resource_id      UUID NOT NULL REFERENCES resources(pkid),
    period           TSTZRANGE NOT NULL,                   -- copy of the appointment's time
    appointment_live BOOLEAN NOT NULL,
    archived_at      TIMESTAMPTZ,
    CONSTRAINT appointment_resources_on_appointment
        FOREIGN KEY (appointment_id, calendar_id, period, appointment_live)
        REFERENCES appointments (pkid, calendar_id, period, is_live) ON UPDATE CASCADE,
    CONSTRAINT appointment_resources_no_double_booking EXCLUDE USING gist
        (resource_id WITH =, period WITH &&) WHERE (appointment_live AND archived_at IS NULL)
);
CREATE UNIQUE INDEX appointment_resources_once ON appointment_resources (appointment_id, resource_id)
    WHERE archived_at IS NULL;
SELECT audit_attach('appointment_resources', ARRAY['period', 'appointment_live']);

-- ===== Crews =====
-- A crew is a named team of users ('Crew A'), company-wide. Membership is dated and sits inside
-- each person's employment, like group membership. A crew is a shortcut for booking: booking it
-- books each member at that moment, so someone on two crews still can't be in two places.
-- A lead sees every booking of the crew's members on My appointments.
CREATE TABLE crews (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name        TEXT NOT NULL CHECK (btrim(name) <> ''),
    notes       TEXT NOT NULL DEFAULT '',                  -- Markdown
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    archived_at TIMESTAMPTZ
);
CREATE UNIQUE INDEX crews_name_unique ON crews (lower(name)) WHERE archived_at IS NULL;
SELECT audit_attach('crews');

CREATE TABLE crew_members (                    -- dated: who was on which crew, when
    pkid       UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    crew_id    UUID NOT NULL REFERENCES crews(pkid),
    user_id    UUID NOT NULL REFERENCES users(pkid),
    starts_at  TIMESTAMPTZ NOT NULL,
    ends_at    TIMESTAMPTZ,                    -- NULL = open-ended
    is_lead    BOOLEAN NOT NULL DEFAULT FALSE,
    employment TSTZRANGE NOT NULL,             -- copy of the person's employment
    CONSTRAINT crew_members_dates_ok CHECK (ends_at IS NULL OR ends_at > starts_at),
    FOREIGN KEY (user_id, employment) REFERENCES users (pkid, employment) ON UPDATE CASCADE,
    CONSTRAINT crew_members_inside_employment
        CHECK (employment @> tstzrange(starts_at, ends_at, '[)')),
    CONSTRAINT crew_members_no_overlap EXCLUDE USING gist
        (crew_id WITH =, user_id WITH =, tstzrange(starts_at, ends_at, '[)') WITH &&)
);
CREATE INDEX ON crew_members (crew_id);
CREATE INDEX ON crew_members (user_id);
SELECT audit_attach('crew_members', ARRAY['employment']);

-- ===== People booked =====
-- Which people an appointment books, one at a time or a whole crew at once. Each row copies the
-- appointment's time and live flag, so one exclusion constraint refuses a person in two
-- overlapping time slots, whichever crews they came through. It also copies the person's
-- employment, so nobody is booked outside it: moving an appointment past someone's last day,
-- or ending someone with live bookings still ahead, is refused until those are archived.
CREATE TABLE appointment_people (
    pkid             UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id      UUID NOT NULL,                        -- the appointment's (key below)
    appointment_id   UUID NOT NULL,
    user_id          UUID NOT NULL REFERENCES users(pkid),
    period           TSTZRANGE NOT NULL,                   -- copy of the appointment's time
    appointment_live BOOLEAN NOT NULL,
    employment       TSTZRANGE NOT NULL,                   -- copy of the person's employment
    archived_at      TIMESTAMPTZ,
    CONSTRAINT appointment_people_on_appointment
        FOREIGN KEY (appointment_id, calendar_id, period, appointment_live)
        REFERENCES appointments (pkid, calendar_id, period, is_live) ON UPDATE CASCADE,
    FOREIGN KEY (user_id, employment) REFERENCES users (pkid, employment) ON UPDATE CASCADE,
    CONSTRAINT appointment_people_inside_employment
        CHECK (archived_at IS NOT NULL OR NOT appointment_live OR employment @> period),
    CONSTRAINT appointment_people_no_double_booking EXCLUDE USING gist
        (user_id WITH =, period WITH &&) WHERE (appointment_live AND archived_at IS NULL)
);
CREATE UNIQUE INDEX appointment_people_once ON appointment_people (appointment_id, user_id)
    WHERE archived_at IS NULL;
CREATE INDEX ON appointment_people (user_id) WHERE archived_at IS NULL;
SELECT audit_attach('appointment_people', ARRAY['period', 'appointment_live', 'employment']);

-- ===== Vendors =====
-- Caterers, rental houses, city offices. Company-wide, so the same caterer serves every
-- calendar. Typing a new name on a shoot need adds it here.
CREATE TABLE vendors (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name        TEXT NOT NULL CHECK (btrim(name) <> ''),
    contact     TEXT NOT NULL DEFAULT '',                  -- Markdown: people, phone, account no.
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    archived_at TIMESTAMPTZ
);
CREATE UNIQUE INDEX vendors_name_unique ON vendors (lower(name)) WHERE archived_at IS NULL;
SELECT audit_attach('vendors');

-- ===== Shoot needs =====
-- Everything a shoot needs that someone has to arrange: food, rented gear, an outside location,
-- a permit, transport, hair and makeup, props, the call sheet. One table for all of them; the
-- need type is the workflow subtype, so a new type is a row, and the key to
-- workflow_subtype_usage means a need only runs on a workflow tagged for its type. It is due at
-- the shoot's start plus needed_offset ('4 hours' for lunch, '0' for call time), and its stages'
-- T-minus deadlines count back from then (shoot_need_times). It copies its appointment's time,
-- so it can never be due after the shoot is over, even once the shoot moves.
CREATE TABLE shoot_needs (
    pkid             UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    workflow_id      UUID NOT NULL REFERENCES workflows(pkid),
    workflow_kind    TEXT NOT NULL DEFAULT 'shoot_need' CHECK (workflow_kind = 'shoot_need'),
    state_id         UUID NOT NULL REFERENCES workflow_states(pkid),
    archived_at      TIMESTAMPTZ,              -- added by mistake; a real cancel is a step
    workflow_subtype TEXT NOT NULL,            -- the need type: 'food', 'rental', 'permit'
    calendar_id      UUID NOT NULL,            -- the appointment's (key below)
    appointment_id   UUID NOT NULL,
    period           TSTZRANGE NOT NULL,       -- copy of the appointment's time
    appointment_live BOOLEAN NOT NULL,
    name             TEXT NOT NULL CHECK (btrim(name) <> ''),  -- 'Crew lunch for 8'
    details          TEXT NOT NULL DEFAULT '',                 -- Markdown; checklists welcome
    vendor_id        UUID REFERENCES vendors(pkid),            -- NULL = in-house
    reference        TEXT CONSTRAINT shoot_needs_reference_ok CHECK (btrim(reference) <> ''),
                                               -- order, booking or permit number
    needed_offset    INTERVAL NOT NULL DEFAULT INTERVAL '0',
    created_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    FOREIGN KEY (workflow_id, workflow_kind) REFERENCES workflows (pkid, kind),
    FOREIGN KEY (workflow_id, state_id) REFERENCES workflow_state_usage (workflow_id, state_id),
    CONSTRAINT shoot_needs_workflow_for_type FOREIGN KEY (workflow_id, workflow_subtype)
        REFERENCES workflow_subtype_usage (workflow_id, subtype),
    CONSTRAINT shoot_needs_on_appointment
        FOREIGN KEY (appointment_id, calendar_id, period, appointment_live)
        REFERENCES appointments (pkid, calendar_id, period, is_live) ON UPDATE CASCADE,
    CONSTRAINT shoot_needs_due_during_shoot
        CHECK (needed_offset >= INTERVAL '0' AND needed_offset < upper(period) - lower(period))
);
CREATE UNIQUE INDEX shoot_needs_name_unique ON shoot_needs (appointment_id, lower(name))
    WHERE archived_at IS NULL;
CREATE INDEX ON shoot_needs (calendar_id) WHERE archived_at IS NULL;
SELECT audit_attach('shoot_needs', ARRAY['period', 'appointment_live']);
SELECT workflow_attach('shoot_needs', 'shoot_need');

-- When each need is due, on the video's primary channel's clock like every other T-minus: the
-- shoot's start as a clock time there, plus the offset, turned back into UTC. So "order food 2
-- days ahead" keeps its clock time across a daylight saving change.
CREATE VIEW shoot_need_times AS
SELECT n.pkid AS need_id, n.calendar_id, a.video_id, n.appointment_id, tz.code AS zone,
       x.due_local, local_to_utc(x.due_local, tz.code) AS due_at
  FROM shoot_needs n
  JOIN appointments a ON a.pkid = n.appointment_id
  JOIN videos v       ON v.pkid = a.video_id
  JOIN channels pc    ON pc.pkid = v.primary_channel_id
  JOIN time_zones tz  ON tz.pkid = pc.time_zone_id
 CROSS JOIN LATERAL (SELECT (a.starts_at AT TIME ZONE tz.code) + n.needed_offset AS due_local) x;

-- ===== Talent and their releases =====
-- The outside people who appear on camera: actors, models, guests, extras. They are not users
-- and sign in to nothing. Contact details are personal data, so the list has its own
-- company-wide Talent screen and only roles given it see them.
CREATE TABLE talent (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name        TEXT NOT NULL CHECK (btrim(name) <> ''),   -- two people can share a name
    contact     TEXT NOT NULL DEFAULT '',                  -- Markdown: phone, email, agent
    notes       TEXT NOT NULL DEFAULT '',                  -- Markdown
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    archived_at TIMESTAMPTZ
);
SELECT audit_attach('talent');

-- Who is booked on a shoot, and in what part ('Host', 'Guest', 'Extra'). Each booking needs a
-- signed talent release before the video can be uploaded or go live.
CREATE TABLE appointment_talent (
    pkid           UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id    UUID NOT NULL,                          -- the appointment's (key below)
    appointment_id UUID NOT NULL,
    talent_id      UUID NOT NULL REFERENCES talent(pkid),
    part           TEXT CONSTRAINT appointment_talent_part_ok CHECK (btrim(part) <> ''),
    archived_at    TIMESTAMPTZ,
    UNIQUE (pkid, calendar_id),
    CONSTRAINT appointment_talent_on_appointment FOREIGN KEY (appointment_id, calendar_id)
        REFERENCES appointments (pkid, calendar_id)
);
CREATE UNIQUE INDEX appointment_talent_once ON appointment_talent (appointment_id, talent_id)
    WHERE archived_at IS NULL;
CREATE INDEX ON appointment_talent (talent_id);
SELECT audit_attach('appointment_talent');

-- The release a booked person signed for that shoot. A row exists only once it is signed, so it
-- always has the signed file and date; a booking with no live row has none yet. One live
-- release per booking: a renewal archives the old one first.
CREATE TABLE talent_releases (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id UUID NOT NULL,                             -- the booking's (key below)
    booking_id  UUID NOT NULL,
    covers      TEXT NOT NULL CHECK (btrim(covers) <> ''), -- Markdown: media, territory, term
    file_url    TEXT NOT NULL CONSTRAINT talent_releases_file_url_ok CHECK (btrim(file_url) <> ''),
    signed_at   TIMESTAMPTZ NOT NULL,
    expires_at  TIMESTAMPTZ,                               -- NULL = never
    archived_at TIMESTAMPTZ,
    CONSTRAINT talent_releases_expiry_after_signing CHECK (expires_at > signed_at),
    CONSTRAINT talent_releases_booking_on_calendar FOREIGN KEY (booking_id, calendar_id)
        REFERENCES appointment_talent (pkid, calendar_id)
);
CREATE UNIQUE INDEX talent_releases_one_per_booking ON talent_releases (booking_id)
    WHERE archived_at IS NULL;
SELECT audit_attach('talent_releases');

-- ===== Releases a video needs, and whether each is in hand =====
-- Stage 5's clearances (due at the video's finish), plus a talent release for everyone booked
-- on the video's live shoots (due when the shoot starts). The publish check (releases_in_hand)
-- reads this view, so a missing or expired talent release now stops an upload too.
CREATE OR REPLACE VIEW video_releases AS
SELECT n.calendar_id, n.video_id, k.code AS kind, k.label AS kind_label, n.pkid AS need_id,
       n.name AS label, v.finish_at AS due_at, c.pkid AS release_id, c.signed_at, c.expires_at,
       CASE WHEN c.pkid IS NULL THEN 'missing'
            WHEN c.expires_at <= now() THEN 'expired' ELSE 'ok' END AS status
  FROM clearance_needs n
  JOIN clearance_kinds k ON k.pkid = n.kind_id
  JOIN planned_videos v  ON v.pkid = n.video_id AND v.archived_at IS NULL
  LEFT JOIN clearances c ON c.need_id = n.pkid AND c.archived_at IS NULL
 WHERE n.archived_at IS NULL
UNION ALL
SELECT b.calendar_id, a.video_id, 'talent', 'Talent release', b.pkid,
       t.name || coalesce(' (' || b.part || ')', '') || ', ' || a.name, a.starts_at, r.pkid,
       r.signed_at, r.expires_at,
       CASE WHEN r.pkid IS NULL THEN 'missing'
            WHEN r.expires_at <= now() THEN 'expired' ELSE 'ok' END
  FROM appointment_talent b
  JOIN talent t       ON t.pkid = b.talent_id
  JOIN appointments a ON a.pkid = b.appointment_id AND a.archived_at IS NULL
  JOIN videos v       ON v.pkid = a.video_id AND v.archived_at IS NULL
  LEFT JOIN talent_releases r ON r.booking_id = b.pkid AND r.archived_at IS NULL
 WHERE b.archived_at IS NULL;

-- ===== Calendar dates =====
-- As in stage 5, plus each appointment (at its start; done when marked done) and every
-- remaining T-minus deadline of each shoot need: its current stage and every later one that
-- has one, counted back from when the need is due, so they move with the shoot.
CREATE OR REPLACE VIEW calendar_entries AS
SELECT v.calendar_id, v.pkid AS video_id, 'finish'::text AS kind, NULL::uuid AS item_id,
       v.working_title AS label, v.finish_at AS due_at, NULL::timestamptz AS done_at
  FROM planned_videos v
 WHERE v.archived_at IS NULL
UNION ALL
SELECT t.calendar_id, t.video_id, 'go_live', t.publication_id, t.channel, t.go_live_at, t.published_at
  FROM publication_times t JOIN videos v ON v.pkid = t.video_id
 WHERE v.archived_at IS NULL AND t.goes_out
UNION ALL
SELECT t.calendar_id, t.video_id, 'upload', t.publication_id, t.channel, t.upload_by, NULL
  FROM publication_times t JOIN videos v ON v.pkid = t.video_id
 WHERE v.archived_at IS NULL AND t.goes_out AND t.upload_by < t.go_live_at
UNION ALL
SELECT v.calendar_id, v.pkid, 'milestone', m.pkid, m.name,
       local_to_utc(v.finish_local - m.before_finish, v.zone), m.done_at
  FROM milestones m JOIN planned_videos v ON v.pkid = m.video_id
 WHERE m.archived_at IS NULL AND v.archived_at IS NULL
UNION ALL
SELECT v.calendar_id, v.pkid, 'stage', nxt.state_id, coalesce(nxt.label, ws.label),
       local_to_utc(v.finish_local - nxt.due_before, v.zone), NULL
  FROM planned_videos v
  JOIN workflow_state_usage cur ON cur.workflow_id = v.workflow_id AND cur.state_id = v.state_id
  JOIN workflow_state_usage nxt ON nxt.workflow_id = v.workflow_id AND nxt.sort_order >= cur.sort_order
                               AND nxt.due_before IS NOT NULL
  JOIN workflow_states ws ON ws.pkid = nxt.state_id
 WHERE v.archived_at IS NULL
UNION ALL
SELECT a.calendar_id, a.video_id, 'appointment', a.pkid, a.name, a.starts_at, a.done_at
  FROM appointments a JOIN videos v ON v.pkid = a.video_id AND v.archived_at IS NULL
 WHERE a.archived_at IS NULL
UNION ALL
SELECT n.calendar_id, t.video_id, 'shoot_need', n.pkid, n.name || ': ' || coalesce(nxt.label, ws.label),
       local_to_utc(t.due_local - nxt.due_before, t.zone), NULL
  FROM shoot_needs n
  JOIN shoot_need_times t ON t.need_id = n.pkid
  JOIN appointments a ON a.pkid = n.appointment_id AND a.archived_at IS NULL
  JOIN videos v ON v.pkid = a.video_id AND v.archived_at IS NULL
  JOIN workflow_state_usage cur ON cur.workflow_id = n.workflow_id AND cur.state_id = n.state_id
  JOIN workflow_state_usage nxt ON nxt.workflow_id = n.workflow_id AND nxt.sort_order >= cur.sort_order
                               AND nxt.due_before IS NOT NULL
  JOIN workflow_states ws ON ws.pkid = nxt.state_id
 WHERE n.archived_at IS NULL;

-- ===== Schedule problems =====
-- Stage 5's rows, plus an appointment that ends later than its T-minus allows (a problem as
-- soon as it is booked, however far ahead) and a shoot need still in a stage whose deadline
-- has passed (a warning from 72 hours before). Talent releases arrive through video_releases.
CREATE OR REPLACE VIEW schedule_problems AS
SELECT x.*, CASE WHEN x.problem = 'appointment_late' OR x.at <= now() THEN 'problem'
                 ELSE 'warning' END AS severity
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
UNION ALL
SELECT a.calendar_id, u.video_id, 'asset_due', a.pkid, a.name || ': ' || coalesce(su.label, ws.label),
       min(u.needed_at)
  FROM asset_uses u
  JOIN assets a ON a.pkid = u.asset_id
  JOIN workflow_state_usage su ON su.workflow_id = a.workflow_id AND su.state_id = a.state_id
  JOIN workflow_states ws ON ws.pkid = a.state_id
 WHERE ws.code NOT IN ('ready', 'approved', 'not_needed')
   AND u.needed_at < now() + INTERVAL '72 hours'
 GROUP BY a.calendar_id, u.video_id, a.pkid, a.name, su.label, ws.label
UNION ALL
SELECT t.calendar_id, t.video_id, 'upload_due', t.publication_id, t.channel || ': not uploaded yet',
       t.upload_by
  FROM publication_times t JOIN videos v ON v.pkid = t.video_id AND v.archived_at IS NULL
 WHERE t.state = 'planned' AND t.upload_by < now() + INTERVAL '72 hours'
UNION ALL
SELECT r.calendar_id, r.video_id, 'release_missing', r.need_id, r.label || ': nothing signed yet',
       r.due_at
  FROM video_releases r
 WHERE r.status = 'missing' AND r.due_at < now() + INTERVAL '72 hours'
UNION ALL
SELECT r.calendar_id, r.video_id, 'release_expiring', r.need_id, r.label || ': expires',
       r.expires_at
  FROM video_releases r
 WHERE r.expires_at < now() + INTERVAL '30 days'
UNION ALL
SELECT a.calendar_id, a.video_id, 'appointment_late', a.pkid, a.name || ': ends after it is needed',
       d.at
  FROM appointments a
  JOIN planned_videos v ON v.pkid = a.video_id AND v.archived_at IS NULL
 CROSS JOIN LATERAL (SELECT local_to_utc(v.finish_local - a.needed_before, v.zone) AS at) d
 WHERE a.archived_at IS NULL AND a.ends_at > d.at
UNION ALL
SELECT n.calendar_id, t.video_id, 'shoot_need_due', n.pkid,
       n.name || ': ' || coalesce(cur.label, ws.label), d.at
  FROM shoot_needs n
  JOIN shoot_need_times t ON t.need_id = n.pkid
  JOIN appointments a ON a.pkid = n.appointment_id AND a.archived_at IS NULL
  JOIN videos v ON v.pkid = a.video_id AND v.archived_at IS NULL
  JOIN workflow_state_usage cur ON cur.workflow_id = n.workflow_id AND cur.state_id = n.state_id
  JOIN workflow_states ws ON ws.pkid = cur.state_id
 CROSS JOIN LATERAL (SELECT local_to_utc(t.due_local - cur.due_before, t.zone) AS at) d
 WHERE n.archived_at IS NULL AND d.at < now() + INTERVAL '72 hours'
) x;

-- ===== The new screens' lists =====
INSERT INTO lists (code, label) VALUES
    ('appointments', 'Appointments'),
    ('appointment_people', 'People booked'),
    ('appointment_resources', 'Rooms booked'),
    ('appointment_talent', 'Talent booked'),
    ('talent_releases', 'Signed talent releases'),
    ('shoot_needs', 'Shoot needs'),
    ('resources', 'Rooms and studios'),
    ('crews', 'Crews'),
    ('crew_members', 'Crew members'),
    ('vendors', 'Vendors'),
    ('talent', 'Talent');
