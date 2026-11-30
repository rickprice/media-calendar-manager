-- Files on the company's shared storage: one file root for the whole app, and paths below it.
-- An asset can point at its file, and an equipment model at a thumbnail picture. The app keeps
-- only the path; the server reads the file from the root when someone opens it. Moving the
-- storage means changing the root once, not every path.

SELECT set_config('app.request_id', gen_random_uuid()::text, true);

-- A path below the file root: forward slashes, no leading slash, no empty, '.' or '..' parts,
-- no backslashes or control characters. So it can never point above the root.
CREATE FUNCTION is_relative_path(p TEXT) RETURNS BOOLEAN
LANGUAGE sql IMMUTABLE STRICT AS $$
    SELECT p <> ''
       AND char_length(p) <= 1000
       AND p !~ '^/'
       AND p !~ '[\\[:cntrl:]]'
       AND NOT ('' = ANY (string_to_array(p, '/')))
       AND NOT ('.' = ANY (string_to_array(p, '/')))
       AND NOT ('..' = ANY (string_to_array(p, '/')))
       AND btrim(p) = p
$$;

-- ===== Settings =====
-- The app's own settings: exactly one row, which is never added to or taken away.
-- file_root is an absolute folder on the server. The FILE_ROOT environment variable, when
-- set, is used in its place (and the settings page says so).
CREATE TABLE app_settings (
    only_row  BOOLEAN PRIMARY KEY DEFAULT TRUE CHECK (only_row),
    file_root TEXT CONSTRAINT app_settings_file_root_ok
              CHECK (file_root = '/' OR (file_root ~ '^/' AND is_relative_path(substr(file_root, 2))))
);
SELECT audit_attach('app_settings');
INSERT INTO app_settings DEFAULT VALUES;

-- ===== Asset files =====
ALTER TABLE assets
    ADD COLUMN file_path TEXT CONSTRAINT assets_file_path_ok CHECK (is_relative_path(file_path));

-- ===== Model thumbnails =====
-- Only picture types a browser shows safely. No SVG: it can carry scripts.
ALTER TABLE equipment_models
    ADD COLUMN thumbnail_path TEXT CONSTRAINT equipment_models_thumbnail_ok
        CHECK (is_relative_path(thumbnail_path)
               AND lower(thumbnail_path) ~ '\.(png|jpe?g|gif|webp|avif)$');

-- ===== Where the share is on each person's computer =====
-- The same share mounts at a different place on each computer (Z:\Media on Windows,
-- /Volumes/Media on a Mac). Each person can say where it is on theirs, so the path the app
-- shows them to copy works there. Empty: they see the server's path.
ALTER TABLE users
    ADD COLUMN local_file_root TEXT CONSTRAINT users_local_file_root_ok
        CHECK (btrim(local_file_root) = local_file_root AND local_file_root <> ''
               AND char_length(local_file_root) <= 1000 AND local_file_root !~ '[[:cntrl:]]');
