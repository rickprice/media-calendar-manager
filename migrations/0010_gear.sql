-- Stage 7: gear. Equipment kinds, models and tagged items (each with an asset tag from the
-- database), where each piece is kept and what it sits inside, wear and damage reports, kit
-- lists (package templates), persistent kits, packages packed for an appointment with their
-- needs, items and counted supplies, check-out and check-in, rented pieces on a rental shoot
-- need, and the gear rows on the problems report. See docs/data-model.md, "Equipment".

-- Migrations run with no signed-in user, so the audit log records the seeds as the server's.
SELECT set_config('app.request_id', gen_random_uuid()::text, true);

-- ===== Kinds of equipment =====
-- Every model has a kind, and the kind's rank says what can hold what: a lower rank holds a
-- higher one (a crate holds a case, a case holds a camera, a camera holds its battery). Ranks
-- leave gaps so a new kind ('Pouch', 25) fits between. Consumables carry no asset tag: they are
-- counted, never tracked piece by piece.
CREATE TABLE equipment_kinds (
    pkid       UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    code       TEXT NOT NULL UNIQUE,
    label      TEXT NOT NULL CHECK (btrim(label) <> ''),
    sort_order INT  NOT NULL,
    is_active  BOOLEAN NOT NULL DEFAULT TRUE,
    nest_rank  SMALLINT NOT NULL,
    is_tagged  BOOLEAN  NOT NULL,
    UNIQUE (pkid, nest_rank, is_tagged)          -- copied onto each model below
);
SELECT audit_attach('equipment_kinds');
INSERT INTO equipment_kinds (code, label, sort_order, nest_rank, is_tagged) VALUES
    ('crate', 'Crate', 10, 10, TRUE),             ('case', 'Case or bag', 20, 20, TRUE),
    ('gear', 'Gear', 30, 30, TRUE),               ('accessory', 'Accessory', 40, 40, TRUE),
    ('consumable', 'Consumable', 50, 90, FALSE);  -- batteries, tape, gels

-- ===== Models =====
-- A kind of thing ('Sony FX3', 'Rode NTG5'). It carries its kind's rank and tag flag, so every
-- item and every count below can be checked against them by key; changing a model's kind
-- carries the new values on (ON UPDATE CASCADE) and is refused where they no longer fit.
CREATE TABLE equipment_models (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name        TEXT NOT NULL CHECK (btrim(name) <> ''),
    kind_id     UUID NOT NULL,
    nest_rank   SMALLINT NOT NULL,                       -- copy of the kind's
    is_tagged   BOOLEAN  NOT NULL,                       -- copy of the kind's
    notes       TEXT NOT NULL DEFAULT '',                -- Markdown
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    archived_at TIMESTAMPTZ,
    FOREIGN KEY (kind_id, nest_rank, is_tagged)
        REFERENCES equipment_kinds (pkid, nest_rank, is_tagged) ON UPDATE CASCADE,
    UNIQUE (pkid, nest_rank, is_tagged),
    UNIQUE (pkid, is_tagged)
);
CREATE UNIQUE INDEX equipment_models_name_unique ON equipment_models (lower(name))
    WHERE archived_at IS NULL;
SELECT audit_attach('equipment_models');

-- ===== Storage locations =====
-- Where gear is kept between jobs: a room, shelf, cage or bin ('Gear room, shelf B3').
CREATE TABLE storage_locations (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name        TEXT NOT NULL CHECK (btrim(name) <> ''),
    notes       TEXT NOT NULL DEFAULT '',                -- Markdown: 'top shelf, left of the door'
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    archived_at TIMESTAMPTZ
);
CREATE UNIQUE INDEX storage_locations_name_unique ON storage_locations (lower(name))
    WHERE archived_at IS NULL;
SELECT audit_attach('storage_locations');

-- ===== Items =====
-- One piece of gear. Its asset tag comes from the database, is printed on a label stuck on the
-- gear and is never reused; the maker's serial is kept too when known. Each item follows the
-- gear workflow (Ready, Out on a job, Needs cleaning, Needs restocking, Damaged, Out for repair,
-- Missing). Consumables have no items: the key to the model's tag flag refuses one.
CREATE TABLE equipment_items (
    pkid          UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    workflow_id   UUID NOT NULL REFERENCES workflows(pkid),
    workflow_kind TEXT NOT NULL DEFAULT 'equipment' CHECK (workflow_kind = 'equipment'),
    state_id      UUID NOT NULL REFERENCES workflow_states(pkid),
    archived_at   TIMESTAMPTZ,                           -- retired, sold, written off or returned
    model_id      UUID NOT NULL,
    nest_rank     SMALLINT NOT NULL,                     -- copy of the model's
    is_tagged     BOOLEAN NOT NULL DEFAULT TRUE
                  CONSTRAINT equipment_items_tagged CHECK (is_tagged),
    asset_tag     BIGINT NOT NULL GENERATED ALWAYS AS IDENTITY UNIQUE,
    serial_number TEXT CONSTRAINT equipment_items_serial_ok CHECK (btrim(serial_number) <> ''),
    nickname      TEXT CONSTRAINT equipment_items_nickname_ok CHECK (btrim(nickname) <> ''),
    storage_location_id UUID REFERENCES storage_locations(pkid),
                                                         -- its home between jobs; NULL = it lives
                                                         -- in whatever holds it, kept where that is
    acquired_at   TIMESTAMPTZ,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    FOREIGN KEY (workflow_id, workflow_kind) REFERENCES workflows (pkid, kind),
    FOREIGN KEY (workflow_id, state_id) REFERENCES workflow_state_usage (workflow_id, state_id),
    CONSTRAINT equipment_items_model_tagged FOREIGN KEY (model_id, nest_rank, is_tagged)
        REFERENCES equipment_models (pkid, nest_rank, is_tagged) ON UPDATE CASCADE,
    UNIQUE (pkid, nest_rank)                             -- copied onto equipment_contents
);
-- One live piece per serial of a model. Live only, so a rental house's camera can be hired
-- again after its last hire was returned (and archived).
CREATE UNIQUE INDEX equipment_items_serial_unique ON equipment_items (model_id, lower(serial_number))
    WHERE archived_at IS NULL;
CREATE INDEX ON equipment_items (model_id) WHERE archived_at IS NULL;
SELECT audit_attach('equipment_items');
SELECT workflow_attach('equipment_items', 'equipment');

-- ===== What is inside or attached to what =====
-- A battery on a camera, the camera in its case, the case in a crate, and since when. A piece is
-- in one place at a time. Each row carries both ranks and the holder must rank lower, so ranks
-- only go up along a chain and nothing can end up inside itself, however deep. Changing a
-- model's kind carries its rank here and is refused if that would break the order.
CREATE TABLE equipment_contents (
    pkid           UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    item_id        UUID NOT NULL,
    item_rank      SMALLINT NOT NULL,
    container_id   UUID NOT NULL,
    container_rank SMALLINT NOT NULL,
    added_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    removed_at     TIMESTAMPTZ,
    FOREIGN KEY (item_id, item_rank) REFERENCES equipment_items (pkid, nest_rank) ON UPDATE CASCADE,
    FOREIGN KEY (container_id, container_rank)
        REFERENCES equipment_items (pkid, nest_rank) ON UPDATE CASCADE,
    CONSTRAINT equipment_contents_holder_ranks_lower CHECK (container_rank < item_rank),
    CONSTRAINT equipment_contents_dates_ok CHECK (removed_at >= added_at),
    CONSTRAINT equipment_contents_one_place EXCLUDE USING gist
        (item_id WITH =, tstzrange(added_at, removed_at, '[)') WITH &&)
);
CREATE INDEX ON equipment_contents (container_id) WHERE removed_at IS NULL;
SELECT audit_attach('equipment_contents', ARRAY['item_rank', 'container_rank']);

-- ===== Wear and damage reports =====
-- What was found wrong with a piece. Where it has been is its packing history (package_items).
-- An open report shows on the problems report while the piece is packed for a shoot to come.
CREATE TABLE equipment_issues (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    item_id     UUID NOT NULL REFERENCES equipment_items(pkid),
    reported_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    description TEXT NOT NULL CHECK (btrim(description) <> ''),  -- 'cracked hot shoe'
    resolved_at TIMESTAMPTZ,
    archived_at TIMESTAMPTZ,                                -- reported by mistake
    CONSTRAINT equipment_issues_resolved_after_report CHECK (resolved_at >= reported_at)
);
CREATE INDEX ON equipment_issues (item_id) WHERE resolved_at IS NULL AND archived_at IS NULL;
SELECT audit_attach('equipment_issues');

-- ===== Kit lists (package templates) =====
-- A kit list for a kind of job ('Interview kit', 'Run-and-gun'): models and how many, never
-- serial numbers. The same gear can be packed by many lists.
CREATE TABLE package_templates (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name        TEXT NOT NULL CHECK (btrim(name) <> ''),
    notes       TEXT NOT NULL DEFAULT '',                -- Markdown
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    archived_at TIMESTAMPTZ
);
CREATE UNIQUE INDEX package_templates_name_unique ON package_templates (lower(name))
    WHERE archived_at IS NULL;
SELECT audit_attach('package_templates');

CREATE TABLE package_template_items (
    pkid                UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    package_template_id UUID NOT NULL REFERENCES package_templates(pkid),
    model_id            UUID NOT NULL REFERENCES equipment_models(pkid),
    quantity            INT  NOT NULL CONSTRAINT package_template_items_quantity_ok
                             CHECK (quantity > 0),
    archived_at         TIMESTAMPTZ
);
CREATE UNIQUE INDEX package_template_items_once
    ON package_template_items (package_template_id, model_id) WHERE archived_at IS NULL;
SELECT audit_attach('package_template_items');

-- ===== Kits =====
-- A real, persistent crate ('Interview kit A') that keeps its gear between jobs. It names the
-- kit list it should hold. The crate is itself a tagged item, and what is in the kit is whatever
-- equipment_contents puts inside it (and inside its cases) right now.
CREATE TABLE kits (
    pkid                UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name                TEXT NOT NULL CHECK (btrim(name) <> ''),
    container_id        UUID NOT NULL REFERENCES equipment_items(pkid),     -- the crate
    package_template_id UUID NOT NULL REFERENCES package_templates(pkid),   -- what it should hold
    notes               TEXT NOT NULL DEFAULT '',                           -- Markdown
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    archived_at         TIMESTAMPTZ
);
CREATE UNIQUE INDEX kits_name_unique ON kits (lower(name)) WHERE archived_at IS NULL;
CREATE UNIQUE INDEX kits_one_per_crate ON kits (container_id) WHERE archived_at IS NULL;
SELECT audit_attach('kits');

-- ===== Packages =====
-- One crate packed for one appointment, on the appointment's calendar. 'Pack from a kit list'
-- copies the list into package_needs (editable afterwards; nothing links back), then real items
-- are added into package_items. Like a booking, a package carries a copy of its appointment's
-- time and live flag; its own is_live also goes false when the package is archived, and that
-- flows on to its items, so archiving a package or its appointment frees the gear.
CREATE TABLE packages (
    pkid             UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id      UUID NOT NULL,                      -- the appointment's (key below)
    appointment_id   UUID NOT NULL,
    name             TEXT NOT NULL CHECK (btrim(name) <> ''),   -- 'Crate 1: camera'
    notes            TEXT NOT NULL DEFAULT '',           -- Markdown
    period           TSTZRANGE NOT NULL,                 -- copy of the appointment's time
    appointment_live BOOLEAN NOT NULL,
    created_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    archived_at      TIMESTAMPTZ,
    is_live          BOOLEAN NOT NULL
                     GENERATED ALWAYS AS (appointment_live AND archived_at IS NULL) STORED,
    CONSTRAINT packages_on_appointment
        FOREIGN KEY (appointment_id, calendar_id, period, appointment_live)
        REFERENCES appointments (pkid, calendar_id, period, is_live) ON UPDATE CASCADE,
    UNIQUE (pkid, calendar_id),                          -- its lines carry the calendar, for
    UNIQUE (pkid, calendar_id, period, is_live)          -- the audit log; packed items its time
);
CREATE UNIQUE INDEX packages_name_unique ON packages (appointment_id, lower(name))
    WHERE archived_at IS NULL;
CREATE INDEX ON packages (calendar_id) WHERE archived_at IS NULL;
SELECT audit_attach('packages', ARRAY['period', 'appointment_live', 'is_live']);

-- What the crate should hold, by model and count.
CREATE TABLE package_needs (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id UUID NOT NULL,                           -- the package's (key below)
    package_id  UUID NOT NULL,
    model_id    UUID NOT NULL REFERENCES equipment_models(pkid),
    quantity    INT  NOT NULL CONSTRAINT package_needs_quantity_ok CHECK (quantity > 0),
    archived_at TIMESTAMPTZ,
    FOREIGN KEY (package_id, calendar_id) REFERENCES packages (pkid, calendar_id)
);
CREATE UNIQUE INDEX package_needs_once ON package_needs (package_id, model_id)
    WHERE archived_at IS NULL;
SELECT audit_attach('package_needs');

-- The tagged pieces actually in the crate. One exclusion constraint refuses a piece in two
-- packages at overlapping times, whichever appointments they are for; moving an appointment or
-- reviving a package into a clash is refused too. Adding a case adds everything in it as rows
-- of their own, so each piece is still booked, checked and missed one by one; scanning the case
-- out or in covers its contents in one go. Ticked as it goes in the crate (packed_at), scanned
-- out when the crate leaves and back in after; who did each is in the audit log.
CREATE TABLE package_items (
    pkid           UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id    UUID NOT NULL,                        -- the package's (key below)
    package_id     UUID NOT NULL,
    item_id        UUID NOT NULL REFERENCES equipment_items(pkid),
    period         TSTZRANGE NOT NULL,                   -- copy of the package's
    package_live   BOOLEAN NOT NULL,
    packed_at      TIMESTAMPTZ,
    checked_out_at TIMESTAMPTZ,
    checked_in_at  TIMESTAMPTZ,
    archived_at    TIMESTAMPTZ,
    CONSTRAINT package_items_packed_before_out CHECK (checked_out_at IS NULL OR packed_at IS NOT NULL),
    CONSTRAINT package_items_out_before_in
        CHECK (checked_in_at IS NULL OR checked_in_at >= checked_out_at),
    CONSTRAINT package_items_in_needs_out CHECK (checked_in_at IS NULL OR checked_out_at IS NOT NULL),
    CONSTRAINT package_items_on_package FOREIGN KEY (package_id, calendar_id, period, package_live)
        REFERENCES packages (pkid, calendar_id, period, is_live) ON UPDATE CASCADE,
    CONSTRAINT package_items_no_double_booking EXCLUDE USING gist
        (item_id WITH =, period WITH &&) WHERE (package_live AND archived_at IS NULL)
);
CREATE UNIQUE INDEX package_items_once ON package_items (package_id, item_id)
    WHERE archived_at IS NULL;
CREATE INDEX ON package_items (item_id);
SELECT audit_attach('package_items', ARRAY['period', 'package_live']);

-- Consumables are counted lines on the checklist ('AA battery: 4'), ticked as they go in. They
-- are used up, so they are not checked back in; the crate goes to Needs restocking instead.
CREATE TABLE package_supplies (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id UUID NOT NULL,                           -- the package's (key below)
    package_id  UUID NOT NULL,
    model_id    UUID NOT NULL,
    is_tagged   BOOLEAN NOT NULL DEFAULT FALSE
                CONSTRAINT package_supplies_consumables_only CHECK (NOT is_tagged),
    quantity    INT  NOT NULL CONSTRAINT package_supplies_quantity_ok CHECK (quantity > 0),
    packed_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    archived_at TIMESTAMPTZ,
    CONSTRAINT package_supplies_model_counted FOREIGN KEY (model_id, is_tagged)
        REFERENCES equipment_models (pkid, is_tagged) ON UPDATE CASCADE,
    FOREIGN KEY (package_id, calendar_id) REFERENCES packages (pkid, calendar_id)
);
CREATE UNIQUE INDEX package_supplies_once ON package_supplies (package_id, model_id)
    WHERE archived_at IS NULL;
SELECT audit_attach('package_supplies');

-- Booking a kit makes a package for the appointment from it: its kit list becomes the package's
-- needs, and the crate and everything in it now are added (all must be Ready, see below). This
-- row says which kit a package came from, so the kit's booking history can be shown.
CREATE TABLE kit_bookings (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id UUID NOT NULL,                           -- the package's (key below)
    package_id  UUID NOT NULL UNIQUE,                    -- a package is one kit at most
    kit_id      UUID NOT NULL REFERENCES kits(pkid),
    FOREIGN KEY (package_id, calendar_id) REFERENCES packages (pkid, calendar_id)
);
SELECT audit_attach('kit_bookings');

-- ===== Rented gear =====
-- Each rented piece is entered as an equipment item and gets an asset tag sticker, so it is
-- packed, checked out and checked back in like the company's own gear. This row says which
-- rental need it came in on: the key to the need's type and calendar means only a rental need can
-- hold rented pieces, and a need with pieces can't change type. Returning (or cancelling) the
-- hire archives these rows and the items.
ALTER TABLE shoot_needs ADD CONSTRAINT shoot_needs_pkid_subtype
    UNIQUE (pkid, workflow_subtype, calendar_id);

CREATE TABLE rental_items (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id UUID NOT NULL,                           -- the need's (key below), for the audit log
    need_id     UUID NOT NULL,
    need_type   TEXT NOT NULL DEFAULT 'rental' CHECK (need_type = 'rental'),
    item_id     UUID NOT NULL REFERENCES equipment_items(pkid),
    archived_at TIMESTAMPTZ,
    CONSTRAINT rental_items_on_rental FOREIGN KEY (need_id, need_type, calendar_id)
        REFERENCES shoot_needs (pkid, workflow_subtype, calendar_id)
);
CREATE UNIQUE INDEX rental_items_one_hire ON rental_items (item_id) WHERE archived_at IS NULL;
CREATE INDEX ON rental_items (need_id) WHERE archived_at IS NULL;
SELECT audit_attach('rental_items');

-- ===== Only Ready gear can be packed =====
-- Whether a piece may be added to a package depends on its state at that moment, which no key
-- can check. Adding it (or reviving an archived row) needs the item live and Ready. Gear that
-- breaks after it was added stays in the package and shows on the problems report instead.
CREATE FUNCTION check_gear_ready() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.archived_at IS NULL AND (TG_OP = 'INSERT' OR OLD.archived_at IS NOT NULL)
       AND NOT EXISTS (SELECT 1 FROM equipment_items i JOIN workflow_states ws ON ws.pkid = i.state_id
                        WHERE i.pkid = NEW.item_id AND ws.code = 'ready' AND i.archived_at IS NULL) THEN
        RAISE EXCEPTION 'only gear in the Ready state can be packed'
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END $$;

CREATE TRIGGER gear_ready BEFORE INSERT OR UPDATE OF archived_at ON package_items
    FOR EACH ROW EXECUTE FUNCTION check_gear_ready();

-- ===== Where each piece is kept =====
-- Walks up what holds each live item now until something has a storage location: the path
-- from the outermost holder in ('Crate A > Bag A > this'), and the location it is kept at.
CREATE VIEW equipment_whereabouts AS
WITH RECURSIVE up AS (
    SELECT i.pkid AS item_id, i.pkid AS at_id, 0 AS depth
      FROM equipment_items i
     WHERE i.archived_at IS NULL
    UNION ALL
    SELECT up.item_id, c.container_id, up.depth + 1
      FROM up
      JOIN equipment_contents c ON c.item_id = up.at_id AND c.removed_at IS NULL
)
SELECT up.item_id,
       string_agg(coalesce(i.nickname, m.name || ' #' || i.asset_tag), ' > '
                  ORDER BY up.depth DESC) FILTER (WHERE up.depth > 0) AS holders,
       (array_agg(sl.name ORDER BY up.depth) FILTER (WHERE sl.pkid IS NOT NULL))[1] AS location
  FROM up
  JOIN equipment_items i ON i.pkid = up.at_id
  JOIN equipment_models m ON m.pkid = i.model_id
  LEFT JOIN storage_locations sl ON sl.pkid = i.storage_location_id AND sl.archived_at IS NULL
 GROUP BY up.item_id;

-- ===== Schedule problems =====
-- Stage 6's rows, plus gear. For appointments still to come: a package holding fewer of a model
-- than it needs, packed gear with an open wear or damage report, and packed gear that is no
-- longer Ready (damaged, out for repair, waiting to be cleaned or restocked). Once a shoot has
-- started, gear not yet checked out; once it has ended, gear checked out but not back in. Gear
-- booked twice cannot happen (the exclusion constraint), so it never shows here.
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
UNION ALL
SELECT p.calendar_id, a.video_id, 'package_short', pn.pkid,
       p.name || ': ' || m.name || ' ' || got.n || ' of ' || pn.quantity, a.starts_at
  FROM package_needs pn
  JOIN packages p          ON p.pkid = pn.package_id AND p.archived_at IS NULL
  JOIN appointments a      ON a.pkid = p.appointment_id AND a.archived_at IS NULL
  JOIN videos v            ON v.pkid = a.video_id AND v.archived_at IS NULL
  JOIN equipment_models m  ON m.pkid = pn.model_id
 CROSS JOIN LATERAL (SELECT CASE WHEN m.is_tagged             -- pieces added, or count packed
          THEN (SELECT count(*) FROM package_items pi JOIN equipment_items i ON i.pkid = pi.item_id
                 WHERE pi.package_id = p.pkid AND pi.archived_at IS NULL AND i.model_id = m.pkid)
          ELSE (SELECT coalesce(sum(s.quantity), 0) FROM package_supplies s
                 WHERE s.package_id = p.pkid AND s.archived_at IS NULL AND s.model_id = m.pkid)
          END::int AS n) got
 WHERE pn.archived_at IS NULL AND a.ends_at > now() AND got.n < pn.quantity
UNION ALL
SELECT DISTINCT p.calendar_id, a.video_id, 'gear_has_issue', i.pkid,
       m.name || ' #' || i.asset_tag || ': ' || ei.description, a.starts_at
  FROM equipment_issues ei
  JOIN equipment_items i  ON i.pkid = ei.item_id
  JOIN equipment_models m ON m.pkid = i.model_id
  JOIN package_items pi   ON pi.item_id = i.pkid AND pi.archived_at IS NULL
  JOIN packages p         ON p.pkid = pi.package_id AND p.archived_at IS NULL
  JOIN appointments a     ON a.pkid = p.appointment_id AND a.archived_at IS NULL
  JOIN videos v           ON v.pkid = a.video_id AND v.archived_at IS NULL
 WHERE ei.resolved_at IS NULL AND ei.archived_at IS NULL AND a.ends_at > now()
UNION ALL
SELECT p.calendar_id, a.video_id, 'gear_not_ready', i.pkid,
       m.name || ' #' || i.asset_tag || ': ' || coalesce(su.label, ws.label), a.starts_at
  FROM package_items pi
  JOIN equipment_items i  ON i.pkid = pi.item_id
  JOIN equipment_models m ON m.pkid = i.model_id
  JOIN workflow_state_usage su ON su.workflow_id = i.workflow_id AND su.state_id = i.state_id
  JOIN workflow_states ws ON ws.pkid = i.state_id
  JOIN packages p         ON p.pkid = pi.package_id AND p.archived_at IS NULL
  JOIN appointments a     ON a.pkid = p.appointment_id AND a.archived_at IS NULL
  JOIN videos v           ON v.pkid = a.video_id AND v.archived_at IS NULL
 WHERE pi.archived_at IS NULL AND pi.checked_out_at IS NULL AND a.starts_at > now()
   AND ws.code NOT IN ('ready', 'in_use')
UNION ALL
SELECT p.calendar_id, a.video_id,
       CASE WHEN pi.checked_out_at IS NULL THEN 'gear_not_checked_out' ELSE 'gear_not_returned' END,
       i.pkid, m.name || ' #' || i.asset_tag || ': ' || p.name,
       CASE WHEN pi.checked_out_at IS NULL THEN a.starts_at ELSE a.ends_at END
  FROM package_items pi
  JOIN equipment_items i  ON i.pkid = pi.item_id
  JOIN equipment_models m ON m.pkid = i.model_id
  JOIN packages p         ON p.pkid = pi.package_id AND p.archived_at IS NULL
  JOIN appointments a     ON a.pkid = p.appointment_id AND a.archived_at IS NULL
  JOIN videos v           ON v.pkid = a.video_id AND v.archived_at IS NULL
 WHERE pi.archived_at IS NULL AND pi.checked_in_at IS NULL
   AND ((pi.checked_out_at IS NULL AND a.starts_at <= now() AND a.done_at IS NULL)
     OR (pi.checked_out_at IS NOT NULL AND a.ends_at < now()))
) x;

-- ===== The new screens' lists =====
INSERT INTO lists (code, label) VALUES
    ('equipment_models', 'Equipment models'),
    ('storage_locations', 'Storage locations'),
    ('equipment_items', 'Equipment'),
    ('equipment_issues', 'Wear and damage'),
    ('package_templates', 'Kit lists'),
    ('package_template_items', 'Kit list lines'),
    ('kits', 'Kits'),
    ('packages', 'Packages'),
    ('package_needs', 'Package needs'),
    ('package_items', 'Packed gear'),
    ('package_supplies', 'Packed supplies');
