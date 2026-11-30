-- Stage 8: templates and the series wizard. Series cadences (a cycle with release times in it)
-- and the functions that lay out slots from one; the kits a video needs (video_kits, deferred
-- from stage 7); and the calendar's templates: video templates with their rundown of library
-- segments, the assets they always use, milestones, kits and publishing defaults, segment
-- templates with their assets, and series templates. See docs/data-model.md, "Series cadence
-- and slots" and "Templates".
--
-- A template is a starting point, not real work: it has no workflow state, no publications and
-- no dates, only offsets, so it can never be scheduled or published by mistake. Copying happens
-- once, in the app ('New video from template', 'Save as template', the series wizard), and
-- nothing links a video to its template afterwards; the audit log records the copy.

-- Migrations run with no signed-in user, so the audit log records the seeds as the server's.
SELECT set_config('app.request_id', gen_random_uuid()::text, true);

-- ===== Series cadences =====
-- Every cycle counts from one fixed clock time, Monday 1 January 2001 00:00, on the series'
-- primary channel's clock. With no start date of its own, a cadence has no moment that could
-- drift when the clocks change or when the series moves to a channel in another zone: 'Tuesday
-- 10:00' in a 7-day cycle is the offset '1 day 10:00', and stays 10:00 on whatever clock the
-- primary channel keeps. A 14-day cycle tells its two weeks apart the same way, and a monthly
-- one counts from the 1st of the month.

-- The start of the cycle that holds the clock time `at`.
CREATE FUNCTION cadence_cycle_start(at TIMESTAMP, cycle INTERVAL) RETURNS TIMESTAMP
LANGUAGE plpgsql IMMUTABLE STRICT PARALLEL SAFE AS $$
DECLARE
    origin CONSTANT TIMESTAMP := TIMESTAMP '2001-01-01 00:00';
    k BIGINT;
BEGIN
    IF cycle <= INTERVAL '0' THEN
        RAISE EXCEPTION 'a cycle must be longer than zero' USING ERRCODE = 'check_violation';
    END IF;
    -- A first guess (months count as 30 days here), then step to the right cycle.
    k := floor(extract(epoch FROM at - origin) / extract(epoch FROM cycle));
    WHILE origin + k * cycle > at LOOP
        k := k - 1;
    END LOOP;
    WHILE origin + (k + 1) * cycle <= at LOOP
        k := k + 1;
    END LOOP;
    RETURN origin + k * cycle;
END $$;

-- The first `how_many` release times of a cadence at or after the clock time `from_local`, in
-- order: the start of each cycle plus each offset in it. These are clock times on the primary
-- channel; local_to_utc() turns each into a moment with the channel's zone when it is shown.
CREATE FUNCTION cadence_slots(cycle INTERVAL, offsets INTERVAL[], from_local TIMESTAMP, how_many INT)
RETURNS SETOF TIMESTAMP
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE AS $$
    SELECT r FROM (
        SELECT DISTINCT cadence_cycle_start(from_local, cycle) + k * cycle + o AS r
          FROM generate_series(0, how_many) k      -- each cycle has at least one release time
         CROSS JOIN unnest(offsets) o
    ) x
     WHERE r >= from_local
     ORDER BY r
     LIMIT how_many
$$;

-- A series' rhythm: a cycle ('7 days', '14 days', '1 month') and one or more release times in
-- it. At most one live cadence per series; changing it archives the old one and adds a new one,
-- so a cadence and its times never change once made. Changing the cadence never moves existing
-- slots: it only sets the dates of slots added later. A series with no cadence has no rhythm
-- (e.g. 'One-offs'), and its videos are added one by one.
CREATE TABLE series_cadences (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id UUID NOT NULL REFERENCES calendars(pkid),      -- always the series' (key below)
    series_id   UUID NOT NULL,
    cycle       INTERVAL NOT NULL
                CONSTRAINT series_cadences_cycle_ok CHECK (cycle > INTERVAL '0'),
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    archived_at TIMESTAMPTZ,
    UNIQUE (pkid, calendar_id, cycle),                          -- target for the times' copy
    CONSTRAINT series_cadences_series_on_calendar FOREIGN KEY (series_id, calendar_id)
        REFERENCES series (pkid, calendar_id)
);
CREATE UNIQUE INDEX series_cadences_one_per_series ON series_cadences (series_id)
    WHERE archived_at IS NULL;
SELECT audit_attach('series_cadences');

-- One release time in a cycle: '1 day 10:00' is Tuesday 10:00 in a weekly cycle. The copy of
-- the cycle (kept equal by the key) lets a CHECK say every time falls inside its cycle. In a
-- monthly cycle a time falls on day 1 to 28, so it lands in every month.
CREATE TABLE cadence_times (
    pkid            UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id     UUID NOT NULL REFERENCES calendars(pkid),
    cadence_id      UUID NOT NULL,
    cycle           INTERVAL NOT NULL,
    offset_in_cycle INTERVAL NOT NULL
                    CONSTRAINT cadence_times_offset_ok CHECK (offset_in_cycle >= INTERVAL '0'),
    CONSTRAINT cadence_times_inside_cycle CHECK (offset_in_cycle < cycle),
    CONSTRAINT cadence_times_in_every_month CHECK (
        (extract(year FROM cycle) = 0 AND extract(month FROM cycle) = 0)
        OR offset_in_cycle < INTERVAL '28 days'),
    CONSTRAINT cadence_times_of_cadence FOREIGN KEY (cadence_id, calendar_id, cycle)
        REFERENCES series_cadences (pkid, calendar_id, cycle)
);
CREATE UNIQUE INDEX cadence_times_unique ON cadence_times (cadence_id, offset_in_cycle);
SELECT audit_attach('cadence_times', ARRAY['cycle']);

-- ===== Kits a video needs =====
-- The kit lists a video's shoots will need ('Interview kit'), usually copied from its video
-- template. Packages for its appointments are packed from them on the Packing screen. Kit lists
-- are company-wide; the row belongs to the video's calendar.
CREATE TABLE video_kits (
    pkid                UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id         UUID NOT NULL REFERENCES calendars(pkid),
    video_id            UUID NOT NULL,
    package_template_id UUID NOT NULL REFERENCES package_templates(pkid),
    archived_at         TIMESTAMPTZ,
    CONSTRAINT video_kits_video_on_calendar FOREIGN KEY (video_id, calendar_id)
        REFERENCES videos (pkid, calendar_id)
);
CREATE UNIQUE INDEX video_kits_unique ON video_kits (video_id, package_template_id)
    WHERE archived_at IS NULL;
SELECT audit_attach('video_kits');

-- ===== Templates =====
-- Every template belongs to a calendar, and its parts check 'same calendar' with one composite
-- key, so a template can't use another calendar's assets, segments or channels.
CREATE TABLE video_templates (
    pkid          UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id   UUID NOT NULL REFERENCES calendars(pkid),
    name          TEXT NOT NULL CHECK (btrim(name) <> ''),     -- 'Weekly episode', 'Review short'
    format_id     UUID NOT NULL REFERENCES video_formats(pkid),
    workflow_id   UUID NOT NULL REFERENCES workflows(pkid),     -- e.g. 'Short' for a Shorts template
    workflow_kind TEXT NOT NULL DEFAULT 'video' CHECK (workflow_kind = 'video'),
    brief         TEXT NOT NULL DEFAULT '',                     -- Markdown
    script        TEXT NOT NULL DEFAULT '',                     -- Markdown
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    archived_at   TIMESTAMPTZ,
    UNIQUE (pkid, calendar_id),
    CONSTRAINT video_templates_workflow_is_video FOREIGN KEY (workflow_id, workflow_kind)
        REFERENCES workflows (pkid, kind)
);
CREATE UNIQUE INDEX video_templates_name_unique ON video_templates (calendar_id, lower(name))
    WHERE archived_at IS NULL;
SELECT audit_attach('video_templates');

-- A segment template stands on its own in the calendar's segment library ('Standard intro',
-- 'Sponsor read'), so it can be dropped into any video or used in any video template's rundown.
CREATE TABLE segment_templates (
    pkid            UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id     UUID NOT NULL REFERENCES calendars(pkid),
    name            TEXT NOT NULL CHECK (btrim(name) <> ''),
    kind_id         UUID NOT NULL REFERENCES segment_kinds(pkid),
    title           TEXT NOT NULL CHECK (btrim(title) <> ''),  -- copied into the new segment
    script          TEXT NOT NULL DEFAULT '',                   -- Markdown
    planned_seconds INT CONSTRAINT segment_templates_planned_seconds_ok CHECK (planned_seconds >= 0),
    project_url     TEXT,                                       -- its editor project, copied too
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    archived_at     TIMESTAMPTZ,
    UNIQUE (pkid, calendar_id)
);
CREATE UNIQUE INDEX segment_templates_name_unique ON segment_templates (calendar_id, lower(name))
    WHERE archived_at IS NULL;
SELECT audit_attach('segment_templates');

-- A video template's rundown: library segments in order. The same library segment may appear
-- twice (a sponsor read at the start and the end). Positions are unique among live lines; the
-- check waits for commit, so a reorder can swap two rows.
CREATE TABLE video_template_segments (
    pkid                UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id         UUID NOT NULL REFERENCES calendars(pkid),
    video_template_id   UUID NOT NULL,
    segment_template_id UUID NOT NULL,
    position            INT  NOT NULL
                        CONSTRAINT video_template_segments_position_ok CHECK (position > 0),
    archived_at         TIMESTAMPTZ,
    CONSTRAINT video_template_segments_template_on_calendar FOREIGN KEY (video_template_id, calendar_id)
        REFERENCES video_templates (pkid, calendar_id),
    CONSTRAINT video_template_segments_segment_on_calendar FOREIGN KEY (segment_template_id, calendar_id)
        REFERENCES segment_templates (pkid, calendar_id),
    CONSTRAINT video_template_segments_position_unique EXCLUDE USING gist
        (video_template_id WITH =, position WITH =) WHERE (archived_at IS NULL)
        DEFERRABLE INITIALLY DEFERRED
);
CREATE INDEX ON video_template_segments (video_template_id) WHERE archived_at IS NULL;
SELECT audit_attach('video_template_segments');

-- Assets the whole video always uses (the channel's end card), with the same T-minus as on a
-- real video: how long before the finish the asset must be ready.
CREATE TABLE video_template_assets (
    pkid              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id       UUID NOT NULL REFERENCES calendars(pkid),
    video_template_id UUID NOT NULL,
    asset_id          UUID NOT NULL,
    notes             TEXT NOT NULL DEFAULT '',
    needed_before     INTERVAL NOT NULL DEFAULT INTERVAL '0'
                      CONSTRAINT video_template_assets_needed_before_ok
                      CHECK (needed_before >= INTERVAL '0'),
    archived_at       TIMESTAMPTZ,
    CONSTRAINT video_template_assets_template_on_calendar FOREIGN KEY (video_template_id, calendar_id)
        REFERENCES video_templates (pkid, calendar_id),
    CONSTRAINT video_template_assets_asset_on_calendar FOREIGN KEY (asset_id, calendar_id)
        REFERENCES assets (pkid, calendar_id)
);
CREATE UNIQUE INDEX video_template_assets_unique ON video_template_assets (video_template_id, asset_id)
    WHERE archived_at IS NULL;
SELECT audit_attach('video_template_assets');

-- Assets a library segment always uses: the standard intro always uses the intro music.
CREATE TABLE segment_template_assets (
    pkid                UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id         UUID NOT NULL REFERENCES calendars(pkid),
    segment_template_id UUID NOT NULL,
    asset_id            UUID NOT NULL,
    notes               TEXT NOT NULL DEFAULT '',
    needed_before       INTERVAL NOT NULL DEFAULT INTERVAL '0'
                        CONSTRAINT segment_template_assets_needed_before_ok
                        CHECK (needed_before >= INTERVAL '0'),
    archived_at         TIMESTAMPTZ,
    CONSTRAINT segment_template_assets_segment_on_calendar FOREIGN KEY (segment_template_id, calendar_id)
        REFERENCES segment_templates (pkid, calendar_id),
    CONSTRAINT segment_template_assets_asset_on_calendar FOREIGN KEY (asset_id, calendar_id)
        REFERENCES assets (pkid, calendar_id)
);
CREATE UNIQUE INDEX segment_template_assets_unique
    ON segment_template_assets (segment_template_id, asset_id) WHERE archived_at IS NULL;
SELECT audit_attach('segment_template_assets');

-- Milestones are T-minus offsets, exactly as on real videos: 'Thumbnail ready, 2 days before
-- finish'.
CREATE TABLE milestone_templates (
    pkid              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id       UUID NOT NULL REFERENCES calendars(pkid),
    video_template_id UUID NOT NULL,
    name              TEXT NOT NULL CHECK (btrim(name) <> ''),
    before_finish     INTERVAL NOT NULL
                      CONSTRAINT milestone_templates_before_finish_ok
                      CHECK (before_finish >= INTERVAL '0'),
    archived_at       TIMESTAMPTZ,
    CONSTRAINT milestone_templates_template_on_calendar FOREIGN KEY (video_template_id, calendar_id)
        REFERENCES video_templates (pkid, calendar_id)
);
CREATE UNIQUE INDEX milestone_templates_name_unique ON milestone_templates (video_template_id, lower(name))
    WHERE archived_at IS NULL;
SELECT audit_attach('milestone_templates');

-- Kit lists a video template brings along, copied into video_kits for each new video.
CREATE TABLE video_template_kits (
    pkid                UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id         UUID NOT NULL REFERENCES calendars(pkid),
    video_template_id   UUID NOT NULL,
    package_template_id UUID NOT NULL REFERENCES package_templates(pkid),
    archived_at         TIMESTAMPTZ,
    CONSTRAINT video_template_kits_template_on_calendar FOREIGN KEY (video_template_id, calendar_id)
        REFERENCES video_templates (pkid, calendar_id)
);
CREATE UNIQUE INDEX video_template_kits_unique ON video_template_kits (video_template_id, package_template_id)
    WHERE archived_at IS NULL;
SELECT audit_attach('video_template_kits');

-- Publishing defaults: one row per channel the new video should go to, with its visibility and
-- standard text. When a template lists any channel, a channel of the new video's group with no
-- row here starts Skipped; a template with no rows leaves every channel a Draft.
CREATE TABLE publication_templates (
    pkid              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id       UUID NOT NULL REFERENCES calendars(pkid),
    video_template_id UUID NOT NULL,
    channel_id        UUID NOT NULL,
    visibility_id     UUID NOT NULL REFERENCES visibilities(pkid),
    is_premiere       BOOLEAN NOT NULL DEFAULT FALSE,
    title             TEXT CONSTRAINT publication_templates_title_ok CHECK (btrim(title) <> ''),  -- NULL: the video's
    description       TEXT NOT NULL DEFAULT '',            -- e.g. the standard links-and-credits footer
    tags              TEXT[] NOT NULL DEFAULT '{}'
                      CONSTRAINT publication_templates_tags_ok CHECK ('' <> ALL (tags)),
    archived_at       TIMESTAMPTZ,
    CONSTRAINT publication_templates_template_on_calendar FOREIGN KEY (video_template_id, calendar_id)
        REFERENCES video_templates (pkid, calendar_id),
    CONSTRAINT publication_templates_channel_on_calendar FOREIGN KEY (channel_id, calendar_id)
        REFERENCES channels (pkid, calendar_id)
);
CREATE UNIQUE INDEX publication_templates_one_per_channel ON publication_templates (video_template_id, channel_id)
    WHERE archived_at IS NULL;
SELECT audit_attach('publication_templates');

-- A series template starts a new series (a new show or season) with its description, how many
-- slots to create, and the video template its episodes start from. The wizard asks for the
-- cadence.
CREATE TABLE series_templates (
    pkid              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id       UUID NOT NULL REFERENCES calendars(pkid),
    name              TEXT NOT NULL CHECK (btrim(name) <> ''),
    description       TEXT NOT NULL DEFAULT '',                 -- Markdown
    video_template_id UUID NOT NULL,
    default_slots     INT NOT NULL DEFAULT 10
                      CONSTRAINT series_templates_default_slots_ok CHECK (default_slots BETWEEN 1 AND 500),
    created_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
    archived_at       TIMESTAMPTZ,
    CONSTRAINT series_templates_template_on_calendar FOREIGN KEY (video_template_id, calendar_id)
        REFERENCES video_templates (pkid, calendar_id)
);
CREATE UNIQUE INDEX series_templates_name_unique ON series_templates (calendar_id, lower(name))
    WHERE archived_at IS NULL;
SELECT audit_attach('series_templates');

-- ===== The new screens' lists =====
INSERT INTO lists (code, label) VALUES
    ('video_kits', 'Video kits'),
    ('video_templates', 'Video templates'),
    ('segment_templates', 'Segment templates'),
    ('video_template_segments', 'Template rundown'),
    ('video_template_assets', 'Template assets'),
    ('segment_template_assets', 'Segment template assets'),
    ('milestone_templates', 'Template milestones'),
    ('video_template_kits', 'Template kits'),
    ('publication_templates', 'Publishing defaults'),
    ('series_templates', 'Series templates');
