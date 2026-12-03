-- Signed forms follow the footage. A signed talent release belongs to the person and a signed
-- location release to the place; either can cover any number of shoots and videos until it
-- expires. Footage says where it came from: the shoot (whose booked people and location come
-- with it), people and a place named by hand (stock, found footage), or that nothing in it
-- needs a release. A video needs a valid form for everyone and everywhere in its own shoots
-- and in the footage it uses, plus its content clearances.

SELECT set_config('app.request_id', gen_random_uuid()::text, true);

-- The views below are rebuilt from scratch.
DROP VIEW schedule_problems;
DROP TRIGGER releases_in_hand ON publications;
DROP VIEW video_releases;

-- ===== Talent releases belong to the person =====
ALTER TABLE talent_releases ADD COLUMN talent_id UUID REFERENCES talent(pkid);
UPDATE talent_releases r SET talent_id = b.talent_id
  FROM appointment_talent b WHERE b.pkid = r.booking_id;
ALTER TABLE talent_releases ALTER COLUMN talent_id SET NOT NULL;
DROP INDEX talent_releases_one_per_booking;
ALTER TABLE talent_releases
    DROP CONSTRAINT talent_releases_booking_on_calendar,
    DROP COLUMN booking_id,
    DROP COLUMN calendar_id;
CREATE INDEX ON talent_releases (talent_id) WHERE archived_at IS NULL;

-- ===== Location releases belong to the place =====
CREATE TABLE location_releases (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    location_id UUID NOT NULL REFERENCES locations(pkid),
    holder      TEXT NOT NULL CHECK (btrim(holder) <> ''),   -- who signed: owner, manager
    covers      TEXT NOT NULL CHECK (btrim(covers) <> ''),   -- Markdown: where, what, how long
    file_url    TEXT CONSTRAINT location_releases_file_url_ok CHECK (btrim(file_url) <> ''),
    file_path   TEXT CONSTRAINT location_releases_file_path_ok CHECK (is_relative_path(file_path)),
    signed_at   TIMESTAMPTZ NOT NULL,
    expires_at  TIMESTAMPTZ,                                 -- NULL = never
    archived_at TIMESTAMPTZ,
    CONSTRAINT location_releases_has_copy CHECK (num_nonnulls(file_url, file_path) >= 1),
    CONSTRAINT location_releases_expiry_after_signing CHECK (expires_at > signed_at)
);
CREATE INDEX ON location_releases (location_id) WHERE archived_at IS NULL;
SELECT audit_attach('location_releases');

-- Signed clearances filed against a location need move to the location; the old rows are
-- archived. From now on a signed clearance is only for content (a book, a clip).
INSERT INTO location_releases (location_id, holder, covers, file_url, file_path, signed_at,
                               expires_at, archived_at)
SELECT n.location_id, c.holder, c.covers, c.file_url, c.file_path, c.signed_at, c.expires_at,
       c.archived_at
  FROM clearances c JOIN clearance_needs n ON n.pkid = c.need_id
 WHERE n.needs_location;
UPDATE clearances c SET archived_at = coalesce(c.archived_at, now())
  FROM clearance_needs n WHERE n.pkid = c.need_id AND n.needs_location;

ALTER TABLE clearances ADD COLUMN for_location BOOLEAN NOT NULL DEFAULT FALSE;
UPDATE clearances c SET for_location = n.needs_location
  FROM clearance_needs n WHERE n.pkid = c.need_id;
ALTER TABLE clearance_needs ADD CONSTRAINT clearance_needs_location_key UNIQUE (pkid, needs_location);
ALTER TABLE clearances
    ADD CONSTRAINT clearances_need_kind FOREIGN KEY (need_id, for_location)
        REFERENCES clearance_needs (pkid, needs_location) ON UPDATE CASCADE,
    ADD CONSTRAINT clearances_content_only CHECK (NOT for_location OR archived_at IS NOT NULL);

-- ===== Where a shoot is =====
ALTER TABLE appointments ADD COLUMN location_id UUID REFERENCES locations(pkid);
CREATE INDEX ON appointments (location_id) WHERE location_id IS NOT NULL;

-- ===== Where footage came from =====
-- Kinds that show people or places, so need their releases.
ALTER TABLE asset_kinds ADD COLUMN is_footage BOOLEAN NOT NULL DEFAULT FALSE;
UPDATE asset_kinds SET is_footage = TRUE WHERE code IN ('a_roll', 'b_roll', 'stock', 'photo');

ALTER TABLE assets
    ADD COLUMN appointment_id UUID,
    ADD COLUMN location_id UUID REFERENCES locations(pkid),
    ADD COLUMN needs_no_release BOOLEAN NOT NULL DEFAULT FALSE,
    ADD CONSTRAINT assets_shoot_on_calendar FOREIGN KEY (appointment_id, calendar_id)
        REFERENCES appointments (pkid, calendar_id),
    ADD CONSTRAINT assets_no_release_means_no_source
        CHECK (NOT needs_no_release OR (appointment_id IS NULL AND location_id IS NULL));
CREATE INDEX ON assets (appointment_id) WHERE appointment_id IS NOT NULL;
CREATE INDEX ON assets (location_id) WHERE location_id IS NOT NULL;

-- People seen or heard in a piece of footage, named by hand (a shoot's booked people come
-- with it already).
CREATE TABLE asset_talent (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    asset_id    UUID NOT NULL REFERENCES assets(pkid),
    talent_id   UUID NOT NULL REFERENCES talent(pkid),
    archived_at TIMESTAMPTZ
);
CREATE UNIQUE INDEX asset_talent_once ON asset_talent (asset_id, talent_id) WHERE archived_at IS NULL;
CREATE INDEX ON asset_talent (talent_id) WHERE archived_at IS NULL;
SELECT audit_attach('asset_talent');

-- ===== Whether a person or a place has a signed form in force =====
-- The one that lasts longest: never-expiring first, then the latest expiry.
CREATE VIEW talent_release_status AS
SELECT t.pkid AS talent_id, r.pkid AS release_id, r.signed_at, r.expires_at,
       CASE WHEN r.pkid IS NULL THEN 'missing'
            WHEN r.expires_at <= now() THEN 'expired' ELSE 'ok' END AS status
  FROM talent t
  LEFT JOIN LATERAL (SELECT x.pkid, x.signed_at, x.expires_at FROM talent_releases x
                      WHERE x.talent_id = t.pkid AND x.archived_at IS NULL
                      ORDER BY x.expires_at IS NULL DESC, x.expires_at DESC
                      LIMIT 1) r ON TRUE;

CREATE VIEW location_release_status AS
SELECT l.pkid AS location_id, r.pkid AS release_id, r.signed_at, r.expires_at,
       CASE WHEN r.pkid IS NULL THEN 'missing'
            WHEN r.expires_at <= now() THEN 'expired' ELSE 'ok' END AS status
  FROM locations l
  LEFT JOIN LATERAL (SELECT x.pkid, x.signed_at, x.expires_at FROM location_releases x
                      WHERE x.location_id = l.pkid AND x.archived_at IS NULL
                      ORDER BY x.expires_at IS NULL DESC, x.expires_at DESC
                      LIMIT 1) r ON TRUE;

-- ===== Releases a video needs, and whether each is in hand =====
-- need_id is the clearance need (content, or a location listed on the video by hand), the
-- person (kind 'talent') or the place (kind 'location'). due_at is the earliest moment one
-- is needed: a shoot's start for its own people and place, when the video needs a piece of
-- footage for the people and place in it, the video's finish for a listed clearance.
CREATE VIEW video_releases AS
WITH people AS (
    -- Booked on the video's own shoots.
    SELECT a.video_id, b.talent_id, a.starts_at AS due_at
      FROM appointment_talent b
      JOIN appointments a ON a.pkid = b.appointment_id AND a.archived_at IS NULL
     WHERE b.archived_at IS NULL
    UNION ALL
    -- In footage the video uses: named on it, or booked on the shoot it came from.
    SELECT u.video_id, x.talent_id, u.needed_at
      FROM asset_uses u
      JOIN asset_talent x ON x.asset_id = u.asset_id AND x.archived_at IS NULL
    UNION ALL
    SELECT u.video_id, b.talent_id, u.needed_at
      FROM asset_uses u
      JOIN assets s ON s.pkid = u.asset_id
      JOIN appointments a ON a.pkid = s.appointment_id AND a.archived_at IS NULL
      JOIN appointment_talent b ON b.appointment_id = a.pkid AND b.archived_at IS NULL
), places AS (
    SELECT a.video_id, a.location_id, a.starts_at AS due_at
      FROM appointments a
     WHERE a.archived_at IS NULL AND a.location_id IS NOT NULL
    UNION ALL
    SELECT u.video_id, s.location_id, u.needed_at
      FROM asset_uses u JOIN assets s ON s.pkid = u.asset_id
     WHERE s.location_id IS NOT NULL
    UNION ALL
    SELECT u.video_id, a.location_id, u.needed_at
      FROM asset_uses u
      JOIN assets s ON s.pkid = u.asset_id
      JOIN appointments a ON a.pkid = s.appointment_id AND a.archived_at IS NULL
     WHERE a.location_id IS NOT NULL
)
SELECT n.calendar_id, n.video_id, k.code AS kind, k.label AS kind_label, n.pkid AS need_id,
       n.name AS label, v.finish_at AS due_at,
       coalesce(c.pkid, ls.release_id) AS release_id,
       coalesce(c.signed_at, ls.signed_at) AS signed_at,
       CASE WHEN n.needs_location THEN ls.expires_at ELSE c.expires_at END AS expires_at,
       CASE WHEN n.needs_location THEN ls.status
            WHEN c.pkid IS NULL THEN 'missing'
            WHEN c.expires_at <= now() THEN 'expired' ELSE 'ok' END AS status
  FROM clearance_needs n
  JOIN clearance_kinds k ON k.pkid = n.kind_id
  JOIN planned_videos v  ON v.pkid = n.video_id AND v.archived_at IS NULL
  LEFT JOIN clearances c ON c.need_id = n.pkid AND c.archived_at IS NULL AND NOT n.needs_location
  LEFT JOIN location_release_status ls ON ls.location_id = n.location_id
 WHERE n.archived_at IS NULL
UNION ALL
SELECT v.calendar_id, p.video_id, 'talent', 'Talent release', p.talent_id, t.name, min(p.due_at),
       s.release_id, s.signed_at, s.expires_at, s.status
  FROM people p
  JOIN videos v ON v.pkid = p.video_id AND v.archived_at IS NULL
  JOIN talent t ON t.pkid = p.talent_id
  JOIN talent_release_status s ON s.talent_id = p.talent_id
 GROUP BY v.calendar_id, p.video_id, p.talent_id, t.name, s.release_id, s.signed_at,
          s.expires_at, s.status
UNION ALL
SELECT v.calendar_id, p.video_id, 'location', 'Location release', p.location_id, l.name,
       min(p.due_at), s.release_id, s.signed_at, s.expires_at, s.status
  FROM places p
  JOIN videos v ON v.pkid = p.video_id AND v.archived_at IS NULL
  JOIN locations l ON l.pkid = p.location_id
  JOIN location_release_status s ON s.location_id = p.location_id
 WHERE NOT EXISTS (SELECT 1 FROM clearance_needs n
                    WHERE n.video_id = p.video_id AND n.location_id = p.location_id
                      AND n.archived_at IS NULL)
 GROUP BY v.calendar_id, p.video_id, p.location_id, l.name, s.release_id, s.signed_at,
          s.expires_at, s.status;

CREATE TRIGGER releases_in_hand BEFORE INSERT OR UPDATE OF state_id ON publications
    FOR EACH ROW EXECUTE FUNCTION check_releases();

-- ===== Schedule problems =====
-- As before, plus footage with no source. Release rows now cover people and places in the
-- footage a video uses.
CREATE VIEW schedule_problems AS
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
UNION ALL
-- Footage a video uses that says nothing of where it came from: no shoot, no people, no place,
-- and not marked as needing no release. Shown whenever it is, a problem once it is needed.
SELECT s.calendar_id, u.video_id, 'footage_unsourced', s.pkid,
       s.name || ': who and where is it?', min(u.needed_at)
  FROM asset_uses u
  JOIN assets s ON s.pkid = u.asset_id
  JOIN asset_kinds k ON k.pkid = s.kind_id AND k.is_footage
 WHERE NOT s.needs_no_release AND s.appointment_id IS NULL AND s.location_id IS NULL
   AND NOT EXISTS (SELECT 1 FROM asset_talent x WHERE x.asset_id = s.pkid AND x.archived_at IS NULL)
 GROUP BY s.calendar_id, u.video_id, s.pkid, s.name
) x;

-- 0021 left out the Locations list, so its saved views had nowhere to go.
INSERT INTO lists (code, label) VALUES
    ('locations', 'Locations'),
    ('location_releases', 'Signed location releases'),
    ('asset_talent', 'People in footage');
