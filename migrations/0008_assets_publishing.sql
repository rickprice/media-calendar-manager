-- Stage 5: assets and publishing. The calendar's asset library and where each asset is used
-- (video_assets, segment_assets); publications, one per video and channel, with skip; their
-- go-live times and upload deadlines (publication_times), which now decide a video's finish;
-- clearances (location releases and content clearances) as deliverables of a video; and the
-- check that stops a publication being uploaded or going live while a release it needs is
-- missing or expired. See docs/data-model.md, "Planning around the release" and "Talent and
-- releases". Talent and talent releases come in stage 6 and join video_releases then.

-- Migrations run with no signed-in user, so the audit log records the seeds as the server's.
SELECT set_config('app.request_id', gen_random_uuid()::text, true);

-- ===== Lookups =====
CREATE TABLE asset_kinds (
    pkid       UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    code       TEXT NOT NULL UNIQUE CHECK (code ~ '^[a-z][a-z0-9_]{0,62}$'),
    label      TEXT NOT NULL CHECK (btrim(label) <> ''),
    sort_order INT  NOT NULL,
    is_active  BOOLEAN NOT NULL DEFAULT TRUE
);
CREATE TABLE visibilities (
    pkid       UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    code       TEXT NOT NULL UNIQUE CHECK (code ~ '^[a-z][a-z0-9_]{0,62}$'),
    label      TEXT NOT NULL CHECK (btrim(label) <> ''),
    sort_order INT  NOT NULL,
    is_active  BOOLEAN NOT NULL DEFAULT TRUE
);
CREATE TABLE clearance_kinds (
    pkid       UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    code       TEXT NOT NULL UNIQUE CHECK (code ~ '^[a-z][a-z0-9_]{0,62}$'),
    label      TEXT NOT NULL CHECK (btrim(label) <> ''),
    sort_order INT  NOT NULL,
    is_active  BOOLEAN NOT NULL DEFAULT TRUE
);
SELECT audit_attach('asset_kinds');
SELECT audit_attach('visibilities');
SELECT audit_attach('clearance_kinds');

INSERT INTO asset_kinds (code, label, sort_order) VALUES
    ('a_roll', 'A-roll', 10), ('b_roll', 'B-roll', 20), ('stock', 'Stock footage', 30),
    ('graphic', 'Graphic', 40), ('lower_third', 'Lower third', 50), ('music', 'Music bed', 60),
    ('sfx', 'Sound effects', 70), ('voiceover', 'Voice-over', 80), ('thumbnail', 'Thumbnail', 90),
    ('captions', 'Captions', 100), ('other', 'Other', 190);
INSERT INTO visibilities (code, label, sort_order) VALUES
    ('public', 'Public', 10), ('unlisted', 'Unlisted', 20), ('private', 'Private', 30);
INSERT INTO clearance_kinds (code, label, sort_order) VALUES
    ('location', 'Location release', 10), ('content', 'Content clearance', 20);

-- ===== Assets =====
-- Assets belong to the calendar's library, not to one video, so the same intro music or logo
-- can be used by many videos. Their state and rights describe the asset itself. The app keeps
-- no files: location is a link or a path (Q6). Rights are three plain columns (Q5); terms or an
-- expiry only make sense with a source.
CREATE TABLE assets (
    pkid               UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id        UUID NOT NULL REFERENCES calendars(pkid),
    kind_id            UUID NOT NULL REFERENCES asset_kinds(pkid),
    name               TEXT NOT NULL CHECK (btrim(name) <> ''),
    workflow_id        UUID NOT NULL REFERENCES workflows(pkid),
    workflow_kind      TEXT NOT NULL DEFAULT 'asset' CHECK (workflow_kind = 'asset'),
    state_id           UUID NOT NULL REFERENCES workflow_states(pkid),
    location           TEXT CONSTRAINT assets_location_ok CHECK (btrim(location) <> ''),
    notes              TEXT NOT NULL DEFAULT '',          -- Markdown
    license_source     TEXT CONSTRAINT assets_license_source_ok CHECK (btrim(license_source) <> ''),
    license_terms      TEXT,                              -- Markdown
    license_expires_at TIMESTAMPTZ,
    created_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
    archived_at        TIMESTAMPTZ,
    UNIQUE (pkid, calendar_id),
    CONSTRAINT assets_license_has_source
        CHECK (license_source IS NOT NULL OR (license_terms IS NULL AND license_expires_at IS NULL)),
    FOREIGN KEY (workflow_id, workflow_kind) REFERENCES workflows (pkid, kind),
    FOREIGN KEY (workflow_id, state_id) REFERENCES workflow_state_usage (workflow_id, state_id)
);
CREATE INDEX ON assets (calendar_id) WHERE archived_at IS NULL;
SELECT audit_attach('assets');
SELECT workflow_attach('assets', 'asset');

-- Where an asset is used. Videos and segments pull assets in; neither is the asset's parent. Two
-- link tables, so no link has an optional segment: an asset is used by the whole video
-- (thumbnail, captions) or by one segment (a B-roll clip, a music bed). The key through the
-- calendar means a video only uses its own calendar's assets. needed_before is the T-minus:
-- how long before the video's finish the asset must be ready.
CREATE TABLE video_assets (
    pkid          UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id   UUID NOT NULL REFERENCES calendars(pkid),
    video_id      UUID NOT NULL,
    asset_id      UUID NOT NULL,
    notes         TEXT NOT NULL DEFAULT '',             -- 'YouTube thumbnail only'
    needed_before INTERVAL NOT NULL DEFAULT INTERVAL '0'
                  CONSTRAINT video_assets_needed_before_ok CHECK (needed_before >= INTERVAL '0'),
    archived_at   TIMESTAMPTZ,                          -- the asset is no longer used here
    CONSTRAINT video_assets_video_on_calendar FOREIGN KEY (video_id, calendar_id)
        REFERENCES videos (pkid, calendar_id),
    CONSTRAINT video_assets_asset_on_calendar FOREIGN KEY (asset_id, calendar_id)
        REFERENCES assets (pkid, calendar_id)
);
CREATE UNIQUE INDEX video_assets_unique ON video_assets (video_id, asset_id) WHERE archived_at IS NULL;
CREATE INDEX ON video_assets (asset_id);
SELECT audit_attach('video_assets');

CREATE TABLE segment_assets (
    pkid          UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id   UUID NOT NULL REFERENCES calendars(pkid),
    segment_id    UUID NOT NULL,
    asset_id      UUID NOT NULL,
    notes         TEXT NOT NULL DEFAULT '',             -- 'only the first 10 seconds'
    needed_before INTERVAL NOT NULL DEFAULT INTERVAL '0'
                  CONSTRAINT segment_assets_needed_before_ok CHECK (needed_before >= INTERVAL '0'),
    archived_at   TIMESTAMPTZ,
    CONSTRAINT segment_assets_segment_on_calendar FOREIGN KEY (segment_id, calendar_id)
        REFERENCES segments (pkid, calendar_id),
    CONSTRAINT segment_assets_asset_on_calendar FOREIGN KEY (asset_id, calendar_id)
        REFERENCES assets (pkid, calendar_id)
);
CREATE UNIQUE INDEX segment_assets_unique ON segment_assets (segment_id, asset_id) WHERE archived_at IS NULL;
CREATE INDEX ON segment_assets (asset_id);
SELECT audit_attach('segment_assets');

-- ===== Publications =====
-- One live row per video and channel: a new video gets a Draft for every channel in its primary
-- channel's group (the primary and its followers); leaving a channel out means moving its row
-- to Skipped, with an optional reason. A video publishes only on its own primary or that
-- primary's followers:
--   * primary_channel_id is the video's primary channel while the row is live, and NULL once it
--     is archived. The keys below hold only for live rows, so they say the video and the
--     channel are in the same group; an archived row keeps its channel as history.
--   * Moving a video to a series on another primary therefore needs its live publications out
--     of the way first. The app archives the ones still in Draft or Skipped and adds Drafts for
--     the new group; one already uploaded or live keeps the move refused.
-- published_at is when it really went live, set by the step to Live.
CREATE TABLE publications (
    pkid               UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id        UUID NOT NULL REFERENCES calendars(pkid),
    video_id           UUID NOT NULL,
    channel_id         UUID NOT NULL,
    primary_channel_id UUID,                -- the video's primary channel; NULL once archived
    workflow_id        UUID NOT NULL REFERENCES workflows(pkid),
    workflow_kind      TEXT NOT NULL DEFAULT 'publication' CHECK (workflow_kind = 'publication'),
    state_id           UUID NOT NULL REFERENCES workflow_states(pkid),
    skip_reason        TEXT,                -- an optional note when skipped
    visibility_id      UUID NOT NULL REFERENCES visibilities(pkid),
    is_premiere        BOOLEAN NOT NULL DEFAULT FALSE,
    title              TEXT CONSTRAINT publications_title_ok CHECK (btrim(title) <> ''),  -- NULL: the video's
    description        TEXT NOT NULL DEFAULT '',                                         -- Markdown
    tags               TEXT[] NOT NULL DEFAULT '{}'
                       CONSTRAINT publications_tags_ok CHECK ('' <> ALL (tags)),
    published_at       TIMESTAMPTZ,
    platform_url       TEXT CONSTRAINT publications_platform_url_ok CHECK (platform_url ~ '^https?://[^\s]+$'),
    created_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
    archived_at        TIMESTAMPTZ,
    CONSTRAINT publications_group_while_live
        CHECK ((archived_at IS NULL) = (primary_channel_id IS NOT NULL)),
    CONSTRAINT publications_video_on_calendar FOREIGN KEY (video_id, calendar_id)
        REFERENCES videos (pkid, calendar_id),
    CONSTRAINT publications_channel_on_calendar FOREIGN KEY (channel_id, calendar_id)
        REFERENCES channels (pkid, calendar_id),
    CONSTRAINT publications_in_video_group FOREIGN KEY (video_id, calendar_id, primary_channel_id)
        REFERENCES videos (pkid, calendar_id, primary_channel_id),
    CONSTRAINT publications_channel_in_group FOREIGN KEY (channel_id, primary_channel_id)
        REFERENCES channels (pkid, primary_channel_id),
    FOREIGN KEY (workflow_id, workflow_kind) REFERENCES workflows (pkid, kind),
    FOREIGN KEY (workflow_id, state_id) REFERENCES workflow_state_usage (workflow_id, state_id)
);
CREATE UNIQUE INDEX publications_one_per_channel ON publications (video_id, channel_id)
    WHERE archived_at IS NULL;
CREATE INDEX ON publications (channel_id) WHERE archived_at IS NULL;
CREATE INDEX ON publications (calendar_id) WHERE archived_at IS NULL;
SELECT audit_attach('publications');
SELECT workflow_attach('publications', 'publication');

-- Every live video already planned gets a Draft on each live channel of its group, as a new
-- one would.
INSERT INTO publications (calendar_id, video_id, channel_id, primary_channel_id, workflow_id,
                          state_id, visibility_id)
SELECT v.calendar_id, v.pkid, ch.pkid, v.primary_channel_id, w.pkid, u.state_id,
       (SELECT pkid FROM visibilities WHERE code = 'public')
  FROM videos v
  JOIN channels ch ON ch.primary_channel_id = v.primary_channel_id AND ch.archived_at IS NULL
 CROSS JOIN workflows w
  JOIN workflow_state_usage u ON u.workflow_id = w.pkid AND u.is_initial
 WHERE v.archived_at IS NULL AND w.kind = 'publication' AND w.is_default;

-- ===== Clearances =====
-- Signed permission a video needs for what it shows or uses: a location release from a property
-- owner, or a content clearance from a rights holder (a passage read from a book, a clip). Each
-- need is a deliverable of the video, met once its signed clearance is filed. A clearance row
-- exists only once it is signed, so it always has the file and the date; a need with no live
-- row has none yet. One live clearance per need: a renewal archives the old one first.
CREATE TABLE clearance_needs (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id UUID NOT NULL REFERENCES calendars(pkid),
    video_id    UUID NOT NULL,
    kind_id     UUID NOT NULL REFERENCES clearance_kinds(pkid),
    name        TEXT NOT NULL CHECK (btrim(name) <> ''),  -- 'Chapter 1 of the book', 'Cafe on King St'
    notes       TEXT NOT NULL DEFAULT '',                 -- Markdown
    archived_at TIMESTAMPTZ,
    UNIQUE (pkid, calendar_id),
    CONSTRAINT clearance_needs_video_on_calendar FOREIGN KEY (video_id, calendar_id)
        REFERENCES videos (pkid, calendar_id)
);
CREATE UNIQUE INDEX clearance_needs_name_unique ON clearance_needs (video_id, lower(name))
    WHERE archived_at IS NULL;
CREATE INDEX ON clearance_needs (video_id) WHERE archived_at IS NULL;
SELECT audit_attach('clearance_needs');

CREATE TABLE clearances (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id UUID NOT NULL REFERENCES calendars(pkid),    -- always the need's (key below)
    need_id     UUID NOT NULL,
    holder      TEXT NOT NULL CHECK (btrim(holder) <> ''),   -- who granted it: owner, publisher
    covers      TEXT NOT NULL CHECK (btrim(covers) <> ''),   -- Markdown: what, where, how long
    file_url    TEXT NOT NULL CONSTRAINT clearances_file_url_ok CHECK (btrim(file_url) <> ''),
    signed_at   TIMESTAMPTZ NOT NULL,
    expires_at  TIMESTAMPTZ,                                 -- NULL = never
    archived_at TIMESTAMPTZ,
    CONSTRAINT clearances_expiry_after_signing CHECK (expires_at > signed_at),
    CONSTRAINT clearances_need_on_calendar FOREIGN KEY (need_id, calendar_id)
        REFERENCES clearance_needs (pkid, calendar_id)
);
CREATE UNIQUE INDEX clearances_one_per_need ON clearances (need_id) WHERE archived_at IS NULL;
SELECT audit_attach('clearances');

-- ===== Each publication's times, and a video's finish =====
-- Replaces stage 4's video_channel_times, which assumed a video went to every live channel of
-- its group. A channel goes live at the release plus its follow delay (none for the primary),
-- and the video must be uploaded there its upload lead before that. Both count on the primary
-- channel's clock (the *_local columns), then turn into UTC with its zone, so "a day later"
-- keeps its clock time across a clock change and no follower goes live before its primary.
-- goes_out is false for a skipped publication and one taken down. Nothing here is stored.
DROP VIEW schedule_problems;
DROP VIEW calendar_entries;
DROP VIEW planned_videos;
DROP VIEW video_channel_times;

CREATE VIEW publication_times AS
SELECT p.pkid AS publication_id, p.video_id, p.calendar_id, p.channel_id, ch.name AS channel,
       ch.is_primary, p.state_id, ws.code AS state,
       ws.code NOT IN ('not_needed', 'removed') AS goes_out,
       p.published_at, tz.code AS zone, x.go_live_local, x.upload_by_local,
       local_to_utc(x.go_live_local, tz.code) AS go_live_at,
       local_to_utc(x.upload_by_local, tz.code) AS upload_by
  FROM publications p
  JOIN videos v          ON v.pkid = p.video_id
  JOIN channels ch       ON ch.pkid = p.channel_id AND ch.archived_at IS NULL
  JOIN channels pc       ON pc.pkid = v.primary_channel_id
  JOIN time_zones tz     ON tz.pkid = pc.time_zone_id
  JOIN workflow_states ws ON ws.pkid = p.state_id
 CROSS JOIN LATERAL (
       SELECT v.release_local + coalesce(ch.follow_delay, INTERVAL '0') AS go_live_local,
              v.release_local + coalesce(ch.follow_delay, INTERVAL '0') - ch.upload_lead
                  AS upload_by_local) x
 WHERE p.archived_at IS NULL;

-- A video with its release in UTC and its finish: the earliest upload deadline over the
-- publications that go out (not skipped, not taken down); the release itself when there are
-- none. Every T-minus counts back from finish_local on the primary channel's clock.
CREATE VIEW planned_videos AS
SELECT v.*, tz.code AS zone, f.finish_local,
       local_to_utc(v.release_local, tz.code) AS release_at,
       local_to_utc(f.finish_local, tz.code) AS finish_at
  FROM videos v
  JOIN channels pc   ON pc.pkid = v.primary_channel_id
  JOIN time_zones tz ON tz.pkid = pc.time_zone_id
 CROSS JOIN LATERAL (
       SELECT coalesce((SELECT min(t.upload_by_local) FROM publication_times t
                         WHERE t.video_id = v.pkid AND t.goes_out), v.release_local) AS finish_local) f;

-- ===== Calendar dates, worked out from each video's release =====
-- As in stage 4, with go-live and upload rows from publications (a go-live's done time is when
-- it really went live) and the moments each asset is needed.
CREATE VIEW calendar_entries AS
SELECT v.calendar_id, v.pkid AS video_id, 'finish'::text AS kind, NULL::uuid AS item_id,
       v.working_title AS label, v.finish_at AS due_at, NULL::timestamptz AS done_at
  FROM planned_videos v
 WHERE v.archived_at IS NULL
UNION ALL
SELECT t.calendar_id, t.video_id, 'go_live', t.publication_id, t.channel, t.go_live_at, t.published_at
  FROM publication_times t JOIN videos v ON v.pkid = t.video_id
 WHERE v.archived_at IS NULL AND t.goes_out
UNION ALL
-- Upload deadlines, where a channel needs the video before it goes live.
SELECT t.calendar_id, t.video_id, 'upload', t.publication_id, t.channel, t.upload_by, NULL
  FROM publication_times t JOIN videos v ON v.pkid = t.video_id
 WHERE v.archived_at IS NULL AND t.goes_out AND t.upload_by < t.go_live_at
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

-- ===== Where each asset is used, and by when =====
-- One row per live use of a live asset by a live video, directly or through a live segment.
-- needed_at counts back from the video's finish on the primary channel's clock.
CREATE VIEW asset_uses AS
SELECT u.asset_id, u.use_id, u.video_id, u.segment_id, u.notes, u.needed_before,
       local_to_utc(v.finish_local - u.needed_before, v.zone) AS needed_at
  FROM (SELECT va.asset_id, va.pkid AS use_id, va.video_id, NULL::uuid AS segment_id, va.notes,
               va.needed_before
          FROM video_assets va
         WHERE va.archived_at IS NULL
        UNION ALL
        SELECT sa.asset_id, sa.pkid, s.video_id, s.pkid, sa.notes, sa.needed_before
          FROM segment_assets sa JOIN segments s ON s.pkid = sa.segment_id AND s.archived_at IS NULL
         WHERE sa.archived_at IS NULL) u
  JOIN planned_videos v ON v.pkid = u.video_id AND v.archived_at IS NULL
  JOIN assets a ON a.pkid = u.asset_id AND a.archived_at IS NULL;

-- ===== Releases a video needs, and whether each is in hand =====
-- Stage 5 has clearances (due at the video's finish); stage 6 adds a talent release for
-- everyone booked on the video's shoots. status: 'missing' (nothing signed), 'expired' or 'ok'.
CREATE VIEW video_releases AS
SELECT n.calendar_id, n.video_id, k.code AS kind, k.label AS kind_label, n.pkid AS need_id,
       n.name AS label, v.finish_at AS due_at, c.pkid AS release_id, c.signed_at, c.expires_at,
       CASE WHEN c.pkid IS NULL THEN 'missing'
            WHEN c.expires_at <= now() THEN 'expired' ELSE 'ok' END AS status
  FROM clearance_needs n
  JOIN clearance_kinds k ON k.pkid = n.kind_id
  JOIN planned_videos v  ON v.pkid = n.video_id AND v.archived_at IS NULL
  LEFT JOIN clearances c ON c.need_id = n.pkid AND c.archived_at IS NULL
 WHERE n.archived_at IS NULL;

-- A video cannot be uploaded (Scheduled) or go live (Published) on any channel while a release
-- it needs is missing or expired. The rule spans several tables, so only a trigger can hold it.
CREATE FUNCTION check_releases() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF (TG_OP = 'INSERT' OR OLD.state_id IS DISTINCT FROM NEW.state_id)
       AND EXISTS (SELECT 1 FROM workflow_states ws
                    WHERE ws.pkid = NEW.state_id AND ws.code IN ('scheduled', 'published'))
       AND EXISTS (SELECT 1 FROM video_releases r
                    WHERE r.video_id = NEW.video_id AND r.status <> 'ok') THEN
        RAISE EXCEPTION 'a release this video needs is missing or expired; file it on the Releases screen first'
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER releases_in_hand BEFORE INSERT OR UPDATE OF state_id ON publications
    FOR EACH ROW EXECUTE FUNCTION check_releases();

-- ===== Schedule problems: the conflicts report =====
-- Stage 4's rows, plus: an asset not ready by the time a video needs it, a publication still in
-- Draft (not uploaded) near its upload deadline, a release still missing near when it is due,
-- and a release that expires within 30 days (a problem once it has). A row is a warning from 72
-- hours before its moment (guess) and a problem once the moment has passed.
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
) x;

-- ===== The new screens' lists =====
INSERT INTO lists (code, label) VALUES
    ('assets', 'Assets'),
    ('video_assets', 'Assets used by videos'),
    ('segment_assets', 'Assets used by segments'),
    ('publications', 'Publishing'),
    ('clearance_needs', 'Clearances needed'),
    ('clearances', 'Signed clearances');
