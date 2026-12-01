-- Folders on the NAS (docs/nas-layout.md). Calendars, series, videos and appointments each keep
-- the folder their files live in, as a path below the file root. The app suggests one from the
-- names when the row is made (the functions below), saves it, and never changes it on its own:
-- renaming a video or moving its release leaves its files where they are. A person can change
-- it, for when the folder really moved. NULL means no folder yet (say, a video whose series has
-- none). No two rows of a table ever share a folder, archived rows included, so an old
-- episode's files are never mixed with a new one's.
--
-- Asset kinds learn where their files usually go: under the calendar's library/, or under an
-- episode's folder. The app suggests these for an asset's file.

-- Migrations run with no signed-in user, so the audit log records these changes as the server's.
SELECT set_config('app.request_id', gen_random_uuid()::text, true);

-- ===== Names =====
-- One part of a folder name: lower case letters, digits and hyphens, at most 40 characters.
-- 'Client: Acme' -> 'client-acme', 'Épisode spécial' -> 'episode-special'.
CREATE FUNCTION folder_slug(name TEXT) RETURNS TEXT
LANGUAGE sql IMMUTABLE STRICT AS $$
    SELECT coalesce(nullif(btrim(left(btrim(regexp_replace(
               translate(lower(name), 'àáâãäåæçèéêëìíîïñòóôõöøùúûüýÿœ',
                                      'aaaaaaaceeeeiiiinoooooouuuuyyo'),
               '[^a-z0-9]+', '-', 'g'), '-'), 40), '-'), ''), 'untitled')
$$;

-- `base`, or `base-2`, `base-3` … : the first that no row of `tbl` has as its folder yet.
CREATE FUNCTION free_folder(tbl REGCLASS, base TEXT) RETURNS TEXT
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    candidate TEXT := base;
    n INT := 1;
    taken BOOLEAN;
BEGIN
    IF base IS NULL THEN
        RETURN NULL;
    END IF;
    LOOP
        EXECUTE format('SELECT EXISTS (SELECT 1 FROM %s WHERE folder_path = $1)', tbl)
           INTO taken USING candidate;
        EXIT WHEN NOT taken;
        n := n + 1;
        candidate := base || '-' || n;
    END LOOP;
    RETURN candidate;
END
$$;

-- ===== Folders =====
ALTER TABLE calendars ADD COLUMN folder_path TEXT
    CONSTRAINT calendars_folder_path_ok CHECK (is_relative_path(folder_path))
    CONSTRAINT calendars_folder_path_unique UNIQUE;
ALTER TABLE series ADD COLUMN folder_path TEXT
    CONSTRAINT series_folder_path_ok CHECK (is_relative_path(folder_path))
    CONSTRAINT series_folder_path_unique UNIQUE;
ALTER TABLE videos ADD COLUMN folder_path TEXT
    CONSTRAINT videos_folder_path_ok CHECK (is_relative_path(folder_path))
    CONSTRAINT videos_folder_path_unique UNIQUE;
ALTER TABLE appointments ADD COLUMN folder_path TEXT
    CONSTRAINT appointments_folder_path_ok CHECK (is_relative_path(folder_path))
    CONSTRAINT appointments_folder_path_unique UNIQUE;

-- The suggested folder for each kind of row, from its names as they are now. Each is free in
-- its table when asked; the UNIQUE keys above settle a race.

-- A calendar: its name. 'Main brand' -> 'main-brand'.
CREATE FUNCTION calendar_folder(calendar_id UUID) RETURNS TEXT
LANGUAGE sql VOLATILE AS $$
    SELECT free_folder('calendars', folder_slug(name)) FROM calendars WHERE pkid = calendar_id
$$;

-- A series: inside its calendar's folder. 'main-brand/sunday-service'.
CREATE FUNCTION series_folder(series_id UUID) RETURNS TEXT
LANGUAGE sql VOLATILE AS $$
    SELECT free_folder('series', c.folder_path || '/' || folder_slug(s.title))
      FROM series s JOIN calendars c ON c.pkid = s.calendar_id
     WHERE s.pkid = series_id
$$;

-- A video: inside its series' folder, by episode number when it has one, since a number
-- doesn't move and a release date often does: 'E012_advent-hope'. Without a number, the date
-- it is planned for now: '2026-12-24_christmas-eve'.
CREATE FUNCTION video_folder(video_id UUID) RETURNS TEXT
LANGUAGE sql VOLATILE AS $$
    SELECT free_folder('videos', s.folder_path || '/'
               || CASE WHEN v.episode_number IS NOT NULL
                       THEN 'E' || lpad(v.episode_number::text, 3, '0')
                       ELSE to_char(v.release_local, 'YYYY-MM-DD') END
               || '_' || folder_slug(v.working_title))
      FROM videos v JOIN series s ON s.pkid = v.series_id
     WHERE v.pkid = video_id
$$;

-- An appointment: a shoot for one video, so in that video's shoots/ folder, by the day it
-- starts on the series' clock. 'main-brand/sunday-service/E012_advent-hope/shoots/
-- 2026-12-03_sermon-studio-a'. A shoot meant for several videos can be moved to the calendar's
-- shoots/ by changing its folder.
CREATE FUNCTION appointment_folder(appointment_id UUID) RETURNS TEXT
LANGUAGE sql VOLATILE AS $$
    SELECT free_folder('appointments', v.folder_path || '/shoots/'
               || to_char(a.starts_at AT TIME ZONE tz.code, 'YYYY-MM-DD')
               || '_' || folder_slug(a.name))
      FROM appointments a
      JOIN videos v ON v.pkid = a.video_id
      JOIN series s ON s.pkid = v.series_id
      JOIN time_zones tz ON tz.pkid = s.time_zone_id
     WHERE a.pkid = appointment_id
$$;

-- Folders for what is already there, one row at a time so each sees the ones before it. Live
-- rows first and oldest first, so they get the plain names.
DO $$
DECLARE
    r RECORD;
BEGIN
    FOR r IN SELECT pkid FROM calendars ORDER BY archived_at IS NOT NULL, created_at, pkid LOOP
        UPDATE calendars SET folder_path = calendar_folder(r.pkid) WHERE pkid = r.pkid;
    END LOOP;
    FOR r IN SELECT pkid FROM series ORDER BY archived_at IS NOT NULL, created_at, pkid LOOP
        UPDATE series SET folder_path = series_folder(r.pkid) WHERE pkid = r.pkid;
    END LOOP;
    FOR r IN SELECT pkid FROM videos ORDER BY archived_at IS NOT NULL, created_at, pkid LOOP
        UPDATE videos SET folder_path = video_folder(r.pkid) WHERE pkid = r.pkid;
    END LOOP;
    FOR r IN SELECT pkid FROM appointments ORDER BY archived_at IS NOT NULL, created_at, pkid LOOP
        UPDATE appointments SET folder_path = appointment_folder(r.pkid) WHERE pkid = r.pkid;
    END LOOP;
END
$$;

-- ===== Where each kind of asset goes =====
-- library_folder is inside the calendar's library/; episode_folder inside an episode's folder.
ALTER TABLE asset_kinds
    ADD COLUMN library_folder TEXT NOT NULL DEFAULT 'other'
        CONSTRAINT asset_kinds_library_folder_ok CHECK (is_relative_path(library_folder)),
    ADD COLUMN episode_folder TEXT NOT NULL DEFAULT 'media'
        CONSTRAINT asset_kinds_episode_folder_ok CHECK (is_relative_path(episode_folder));

UPDATE asset_kinds k
   SET library_folder = f.library_folder, episode_folder = f.episode_folder
  FROM (VALUES ('a_roll',      'other',        'media/footage'),
               ('b_roll',      'b-roll',       'media/footage'),
               ('stock',       'stock',        'media/footage'),
               ('graphic',     'graphics',     'media/graphics'),
               ('photo',       'photos',       'media/photos'),
               ('lower_third', 'lower-thirds', 'media/graphics'),
               ('music',       'music',        'media/audio'),
               ('sfx',         'sfx',          'media/audio'),
               ('voiceover',   'other',        'media/audio'),
               ('thumbnail',   'graphics',     'thumbnails'),
               ('captions',    'other',        'captions'),
               ('other',       'other',        'media'))
       AS f (code, library_folder, episode_folder)
 WHERE k.code = f.code;

-- The folder an asset's file would go in: its one video's folder when exactly one live video
-- uses it (directly or through a segment) and that video has a folder, else its calendar's
-- library. NULL when neither has a folder.
CREATE FUNCTION asset_folder(asset_id UUID) RETURNS TEXT
LANGUAGE sql STABLE AS $$
    WITH users AS (
        SELECT va.video_id FROM video_assets va
          JOIN videos v ON v.pkid = va.video_id AND v.archived_at IS NULL
         WHERE va.asset_id = asset_folder.asset_id AND va.archived_at IS NULL
        UNION
        SELECT s.video_id FROM segment_assets sa
          JOIN segments s ON s.pkid = sa.segment_id AND s.archived_at IS NULL
          JOIN videos v ON v.pkid = s.video_id AND v.archived_at IS NULL
         WHERE sa.asset_id = asset_folder.asset_id AND sa.archived_at IS NULL
    )
    SELECT CASE WHEN (SELECT count(*) FROM users) = 1
                 AND (SELECT v.folder_path FROM videos v JOIN users u ON u.video_id = v.pkid) IS NOT NULL
                THEN (SELECT v.folder_path FROM videos v JOIN users u ON u.video_id = v.pkid)
                     || '/' || k.episode_folder
                ELSE c.folder_path || '/library/' || k.library_folder END
      FROM assets a
      JOIN asset_kinds k ON k.pkid = a.kind_id
      JOIN calendars c ON c.pkid = a.calendar_id
     WHERE a.pkid = asset_folder.asset_id
$$;
