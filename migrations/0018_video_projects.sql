-- A video's Kdenlive project: the starter project the app writes into the video's folder
-- (docs/nas-layout.md, "Make starter project"), or one an editor points it at. A path below the
-- file root. Segments keep their own project_url for anyone editing a segment on its own.

SELECT set_config('app.request_id', gen_random_uuid()::text, true);

ALTER TABLE videos ADD COLUMN project_path TEXT
    CONSTRAINT videos_project_path_ok CHECK (is_relative_path(project_path));
