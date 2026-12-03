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
-- Two more warnings, in their own view with the same columns as schedule_problems, which the
-- Problems report reads alongside it: a file used from outside the file root, and a project the
-- scan couldn't read. Both stay warnings however long they last: nothing is late, it just
-- needs fixing.
CREATE VIEW project_warnings AS
SELECT o.calendar_id, o.video_id, 'outside_file'::text AS problem, o.pkid AS item_id,
       o.path || ': outside the file root' AS label, o.seen_at AS at, 'warning'::text AS severity
  FROM project_outside_files o JOIN videos v ON v.pkid = o.video_id AND v.archived_at IS NULL
 WHERE o.archived_at IS NULL
UNION ALL
SELECT v.calendar_id, v.pkid, 'project_unreadable', v.pkid, v.project_problem, v.project_problem_at,
       'warning'
  FROM videos v
 WHERE v.archived_at IS NULL AND v.project_problem IS NOT NULL;
