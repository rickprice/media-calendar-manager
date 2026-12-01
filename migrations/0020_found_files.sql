-- Finding new files on the NAS (docs/nas-layout.md, "Finding new files"). The scanner walks the
-- file root and lists each file no asset has yet, with the calendar and video whose folder it
-- is in and the asset kind its folder suggests. A person then adds it as a new asset, matches it
-- to a planned asset still waiting for its file, or ignores it. Folders an admin marks to add by
-- themselves skip that step. Rows are never deleted: a find stays, resolved.

-- Migrations run with no signed-in user, so the audit log records the seeds as the server's.
SELECT set_config('app.request_id', gen_random_uuid()::text, true);

INSERT INTO screens (code, label, sort_order, is_company_wide)
VALUES ('found_files', 'Found files', 45, FALSE);

-- ===== Which folder says what a file is =====
-- A folder is a run of folder names that can sit anywhere in a path: `library/music` matches
-- main-brand/library/music/theme.wav. The rule nearest the file wins (so shoots/…/stills/ is a
-- Photo, not A-roll). No kind means files there are not assets, and the scanner skips them.
CREATE TABLE found_file_folders (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    folder      TEXT NOT NULL CONSTRAINT found_file_folders_folder_ok CHECK (is_relative_path(folder)),
    kind_id     UUID REFERENCES asset_kinds(pkid),
    auto_add    BOOLEAN NOT NULL DEFAULT FALSE,
    archived_at TIMESTAMPTZ,
    CONSTRAINT found_file_folders_auto_add_has_kind CHECK (NOT auto_add OR kind_id IS NOT NULL)
);
CREATE UNIQUE INDEX found_file_folders_folder_unique ON found_file_folders (folder)
    WHERE archived_at IS NULL;
SELECT audit_attach('found_file_folders');

INSERT INTO found_file_folders (folder, kind_id)
SELECT f.folder, k.pkid
  FROM (VALUES ('shoots',               'a_roll'),
               ('stills',               'photo'),
               ('library/photos',       'photo'),
               ('media/photos',         'photo'),
               ('library/b-roll',       'b_roll'),
               ('media/footage',        'b_roll'),
               ('library/stock',        'stock'),
               ('library/graphics',     'graphic'),
               ('media/graphics',       'graphic'),
               ('_package/graphics',    'graphic'),
               ('_package/open',        'graphic'),
               ('_package/close',       'graphic'),
               ('library/lower-thirds', 'lower_third'),
               ('library/music',        'music'),
               ('_package/music',       'music'),
               ('library/sfx',          'sfx'),
               ('media/audio',          'voiceover'),
               ('thumbnails',           'thumbnail'),
               ('captions',             'captions'),
               ('library/other',        'other'),
               ('exports',              NULL),
               ('project',              NULL),
               ('reports',              NULL),
               ('paperwork',            NULL))
       AS f (folder, code)
  LEFT JOIN asset_kinds k ON k.code = f.code;

-- ===== What the scanner found =====
-- The calendar is the one whose folder holds the file; the video and kind are guesses a person
-- can change. A find ends either as an asset (added or matched) or ignored, never both.
CREATE TABLE found_files (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id UUID NOT NULL REFERENCES calendars(pkid),
    path        TEXT NOT NULL CONSTRAINT found_files_path_ok CHECK (is_relative_path(path)),
    size_bytes  BIGINT NOT NULL CONSTRAINT found_files_size_ok CHECK (size_bytes >= 0),
    modified_at TIMESTAMPTZ NOT NULL,
    found_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    video_id    UUID,
    kind_id     UUID REFERENCES asset_kinds(pkid),
    asset_id    UUID,
    ignored_at  TIMESTAMPTZ,
    CONSTRAINT found_files_path_unique UNIQUE (path),
    CONSTRAINT found_files_asset_unique UNIQUE (asset_id),
    CONSTRAINT found_files_one_outcome CHECK (asset_id IS NULL OR ignored_at IS NULL),
    CONSTRAINT found_files_video_on_calendar FOREIGN KEY (video_id, calendar_id)
        REFERENCES videos (pkid, calendar_id),
    CONSTRAINT found_files_asset_on_calendar FOREIGN KEY (asset_id, calendar_id)
        REFERENCES assets (pkid, calendar_id)
);
CREATE INDEX ON found_files (calendar_id, found_at) WHERE asset_id IS NULL AND ignored_at IS NULL;
SELECT audit_attach('found_files');

-- The scanner skips paths an asset already has.
CREATE INDEX ON assets (file_path) WHERE file_path IS NOT NULL;
