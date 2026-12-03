-- Keeping the database in step with each video's Kdenlive project. The editor works in
-- Kdenlive; a scan reads the files on the project's timeline and records them as the video's
-- assets (adding an asset for a file on the NAS that has none yet), and stops recording the
-- ones the project no longer uses. A file outside the file root can't be an asset, so it is
-- listed as a warning until the project stops using it. See docs/nas-layout.md, "Kdenlive
-- projects stay in step".

-- Migrations run with no signed-in user, so the audit log records the changes as the server's.
SELECT set_config('app.request_id', gen_random_uuid()::text, true);

-- ===== Uses the project added =====
-- The scan only ever ends uses it added itself; a use a person added stays until they end it.
ALTER TABLE video_assets ADD COLUMN from_project BOOLEAN NOT NULL DEFAULT FALSE;

-- ===== A project the scan couldn't read =====
-- Why, and since when. Only a video with a project can have one, and both or neither are set.
ALTER TABLE videos
    ADD COLUMN project_problem    TEXT CONSTRAINT videos_project_problem_ok
                                  CHECK (btrim(project_problem) <> ''),
    ADD COLUMN project_problem_at TIMESTAMPTZ,
    ADD CONSTRAINT videos_project_problem_when
        CHECK ((project_problem IS NULL) = (project_problem_at IS NULL)),
    ADD CONSTRAINT videos_project_problem_has_project
        CHECK (project_problem IS NULL OR project_path IS NOT NULL);

-- ===== Files used from outside the file root =====
-- One live row per video and file while its project uses it; archived once it doesn't.
-- path is the full path the project names, as Kdenlive saved it.
CREATE TABLE project_outside_files (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id UUID NOT NULL REFERENCES calendars(pkid),
    video_id    UUID NOT NULL,
    path        TEXT NOT NULL CONSTRAINT project_outside_files_path_ok
                CHECK (path ~ '^/' AND char_length(path) <= 4000 AND path !~ '[[:cntrl:]]'),
    seen_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    archived_at TIMESTAMPTZ,
    CONSTRAINT project_outside_files_video_on_calendar FOREIGN KEY (video_id, calendar_id)
        REFERENCES videos (pkid, calendar_id)
);
CREATE UNIQUE INDEX project_outside_files_unique ON project_outside_files (video_id, path)
    WHERE archived_at IS NULL;
SELECT audit_attach('project_outside_files');

-- ===== The problems report =====
-- Two more warnings: a file used from outside the file root, and a project the scan couldn't
-- read. Both stay warnings however long they last: nothing is late, it just needs fixing.
CREATE OR REPLACE VIEW schedule_problems AS
SELECT x.*, CASE WHEN x.problem IN ('outside_file', 'project_unreadable') THEN 'warning'
                 WHEN x.problem = 'appointment_late' OR x.at <= now() THEN 'problem'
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
SELECT o.calendar_id, o.video_id, 'outside_file', o.pkid, o.path || ': outside the file root',
       o.seen_at
  FROM project_outside_files o JOIN videos v ON v.pkid = o.video_id AND v.archived_at IS NULL
 WHERE o.archived_at IS NULL
UNION ALL
SELECT v.calendar_id, v.pkid, 'project_unreadable', v.pkid, v.project_problem, v.project_problem_at
  FROM videos v
 WHERE v.archived_at IS NULL AND v.project_problem IS NOT NULL
) x;
