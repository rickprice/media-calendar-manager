-- Shoot slates (issue 37, docs/nas-layout.md "Slates"). A shoot's slate is a field-label label:
-- a QR code held up in front of the cameras, and the same fields played as timecode into the
-- sound. The app prints it from the shoot's page and reads it back out of the footage the
-- scanner finds, so each clip, sound file or photo is filed with its shoot.

-- ===== A number for each shoot's slate =====
-- field-label carries a whole number as the label's id, and shoots are UUIDs, so each shoot
-- gets its own number, set once and never reused. One database is one company, so the number
-- is company-wide.
ALTER TABLE appointments
    ADD COLUMN slate_number BIGINT GENERATED ALWAYS AS IDENTITY
        CONSTRAINT appointments_slate_number_unique UNIQUE;

-- ===== Where the slate and timecode page lives =====
-- field-label-tools' web page (label-qr-gui/web/index.html), hosted anywhere. The shoot's page
-- links to it with the slate's fields filled in. None: the shoot's page shows only the QR code.
ALTER TABLE app_settings
    ADD COLUMN slate_page_url TEXT
        CONSTRAINT app_settings_slate_page_url_ok
        CHECK (slate_page_url ~ '^https?://[^[:space:]?#]+$' AND length(slate_page_url) <= 1000);

-- ===== What a found file's slate says =====
-- One row once the reader has looked at a find. No label: it looked and found none. A label
-- came either from a QR code in the picture (from_qr) or from the timecode in the sound. The
-- shoot is the one whose slate number the label carries, if there is one.
CREATE TABLE found_file_slates (
    found_file_id  UUID PRIMARY KEY REFERENCES found_files(pkid),
    read_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
    from_qr        BOOLEAN,
    label          JSONB,
    appointment_id UUID REFERENCES appointments(pkid),
    CONSTRAINT found_file_slates_label_has_source CHECK ((label IS NULL) = (from_qr IS NULL)),
    CONSTRAINT found_file_slates_label_is_object
        CHECK (label IS NULL OR jsonb_typeof(label) = 'object'),
    CONSTRAINT found_file_slates_shoot_needs_label CHECK (appointment_id IS NULL OR label IS NOT NULL)
);
CREATE INDEX ON found_file_slates (appointment_id) WHERE appointment_id IS NOT NULL;
SELECT audit_attach('found_file_slates');

-- The folder a path is in: 'a/b/c.mov' is 'a/b'.
CREATE FUNCTION path_folder(p TEXT) RETURNS TEXT
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE AS $$
    SELECT CASE WHEN strpos(p, '/') = 0 THEN '' ELSE regexp_replace(p, '/[^/]*$', '') END
$$;

-- Which files a QR slate carries on to, and in what order. Usually the folder the file is in,
-- by file name. A camera card that fills a numbered folder (DCF: DCIM/100CANON, 101CANON,
-- 100GOPRO…) rolls over into the next number, so those folders count as one run, in order:
-- the group is the folder holding them (…/DCIM) and the order is the folder number, then the
-- file name ('101/IMG_0001.CR3').
CREATE FUNCTION is_card_folder(name TEXT) RETURNS BOOLEAN
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE AS $$
    SELECT name ~ '^[1-9][0-9]{2}[0-9A-Za-z_]{5}$'
$$;

-- PG 18 inlines these two bodies at every call site (e.g. the index below), and inlining
-- resolves unqualified names with a locked-down search_path unless the function pins its
-- own -- without this, inlining slate_group/slate_order fails with "function path_folder
-- (text) does not exist" even though path_folder exists and is on the normal search_path.
CREATE FUNCTION slate_group(p TEXT) RETURNS TEXT
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE
SET search_path = public, pg_catalog AS $$
    SELECT CASE WHEN is_card_folder(regexp_replace(path_folder(p), '^.*/', ''))
                THEN path_folder(path_folder(p))
                ELSE path_folder(p) END
$$;

CREATE FUNCTION slate_order(p TEXT) RETURNS TEXT
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE
SET search_path = public, pg_catalog AS $$
    SELECT CASE WHEN is_card_folder(regexp_replace(path_folder(p), '^.*/', ''))
                THEN left(regexp_replace(path_folder(p), '^.*/', ''), 3) || '/'
                ELSE '' END
           || regexp_replace(p, '^.*/', '')
$$;
-- Compared byte by byte ("C"), the way cameras number files, whatever the database's locale.
CREATE INDEX found_files_slate_run ON found_files (slate_group(path), (slate_order(path) COLLATE "C"));

-- ===== Which shoot each find belongs to =====
-- A file's own slate wins. A file with none (a camera clip shot after the slate clip, a photo
-- after the photo of the slate) follows the nearest QR slate before it in its run (above):
-- cameras number their files in the order they shot them. A later QR slate starts the next
-- shoot, even one the app doesn't know. Files not read yet follow too, until they are.
CREATE VIEW found_file_shoots AS
SELECT f.pkid AS found_file_id,
       coalesce(own.appointment_id, prev.appointment_id) AS appointment_id,
       own.label IS NULL AS follows,
       CASE WHEN own.label IS NULL THEN prev.path END AS slate_path
  FROM found_files f
  LEFT JOIN found_file_slates own ON own.found_file_id = f.pkid
  LEFT JOIN LATERAL (
        SELECT m.path, s.appointment_id
          FROM found_files m
          JOIN found_file_slates s ON s.found_file_id = m.pkid AND s.from_qr
         WHERE slate_group(m.path) = slate_group(f.path)
           AND slate_order(m.path) COLLATE "C" < slate_order(f.path) COLLATE "C"
         ORDER BY slate_order(m.path) COLLATE "C" DESC
         LIMIT 1) prev ON own.label IS NULL
 WHERE own.appointment_id IS NOT NULL OR prev.appointment_id IS NOT NULL;
