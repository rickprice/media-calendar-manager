-- Signed forms on the NAS. Each person on the talent list gets a folder for their signed
-- releases (personal data, under _company/paperwork/talent/), and a signed release or
-- clearance can point at a file in the file root, uploaded from a phone or browser, instead
-- of (or as well as) a link.

SELECT set_config('app.request_id', gen_random_uuid()::text, true);

-- ===== A folder for each person =====
ALTER TABLE talent ADD COLUMN folder_path TEXT
    CONSTRAINT talent_folder_path_ok CHECK (is_relative_path(folder_path))
    CONSTRAINT talent_folder_path_unique UNIQUE;

-- A person: '_company/paperwork/talent/jane-doe' (two Jane Does: 'jane-doe-2').
CREATE FUNCTION talent_folder(talent_id UUID) RETURNS TEXT
LANGUAGE sql VOLATILE AS $$
    SELECT free_folder('talent', '_company/paperwork/talent/' || folder_slug(name))
      FROM talent WHERE pkid = talent_id
$$;

DO $$
DECLARE
    r RECORD;
BEGIN
    FOR r IN SELECT pkid FROM talent ORDER BY archived_at IS NOT NULL, created_at, pkid LOOP
        UPDATE talent SET folder_path = talent_folder(r.pkid) WHERE pkid = r.pkid;
    END LOOP;
END
$$;

-- ===== The signed copy: a file on the NAS, a link, or both =====
-- A release still exists only once signed, so it always has one or the other.
ALTER TABLE talent_releases
    ALTER COLUMN file_url DROP NOT NULL,
    ADD COLUMN file_path TEXT CONSTRAINT talent_releases_file_path_ok CHECK (is_relative_path(file_path)),
    ADD CONSTRAINT talent_releases_has_copy CHECK (num_nonnulls(file_url, file_path) >= 1);

ALTER TABLE clearances
    ALTER COLUMN file_url DROP NOT NULL,
    ADD COLUMN file_path TEXT CONSTRAINT clearances_file_path_ok CHECK (is_relative_path(file_path)),
    ADD CONSTRAINT clearances_has_copy CHECK (num_nonnulls(file_url, file_path) >= 1);

-- ===== Locations =====
-- Places the company shoots that it doesn't own (a cafe, a park, someone's house), each with
-- its own folder of signed location releases: '_company/paperwork/locations/cafe-on-king'.
-- Company-wide, behind a Locations screen of their own (an owner's contact details).
INSERT INTO screens (code, label, sort_order, is_company_wide)
VALUES ('locations', 'Locations', 148, TRUE);

CREATE TABLE locations (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name        TEXT NOT NULL CHECK (btrim(name) <> ''),
    address     TEXT NOT NULL DEFAULT '',                  -- Markdown
    contact     TEXT NOT NULL DEFAULT '',                  -- Markdown: owner, manager, phone
    notes       TEXT NOT NULL DEFAULT '',                  -- Markdown
    folder_path TEXT CONSTRAINT locations_folder_path_ok CHECK (is_relative_path(folder_path))
                     CONSTRAINT locations_folder_path_unique UNIQUE,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    archived_at TIMESTAMPTZ
);
CREATE UNIQUE INDEX locations_name_unique ON locations (lower(name)) WHERE archived_at IS NULL;
SELECT audit_attach('locations');

CREATE FUNCTION location_folder(location_id UUID) RETURNS TEXT
LANGUAGE sql VOLATILE AS $$
    SELECT free_folder('locations', '_company/paperwork/locations/' || folder_slug(name))
      FROM locations WHERE pkid = location_id
$$;

-- A location release is for one location; a content clearance is for none. The kind says
-- which, and the need carries it so the database can hold the two together.
ALTER TABLE clearance_kinds ADD COLUMN needs_location BOOLEAN NOT NULL DEFAULT FALSE;
UPDATE clearance_kinds SET needs_location = TRUE WHERE code = 'location';
ALTER TABLE clearance_kinds ADD CONSTRAINT clearance_kinds_location_key UNIQUE (pkid, needs_location);

ALTER TABLE clearance_needs
    ADD COLUMN location_id UUID REFERENCES locations(pkid),
    ADD COLUMN needs_location BOOLEAN;
UPDATE clearance_needs n SET needs_location = k.needs_location
  FROM clearance_kinds k WHERE k.pkid = n.kind_id;

-- Every location release already listed gets a location of its own name (one per name).
INSERT INTO locations (name)
SELECT DISTINCT ON (lower(btrim(n.name))) btrim(n.name)
  FROM clearance_needs n
 WHERE n.needs_location
 ORDER BY lower(btrim(n.name)), n.archived_at IS NOT NULL;
UPDATE clearance_needs n SET location_id = l.pkid
  FROM locations l
 WHERE n.needs_location AND lower(l.name) = lower(btrim(n.name));

DO $$
DECLARE
    r RECORD;
BEGIN
    FOR r IN SELECT pkid FROM locations ORDER BY created_at, pkid LOOP
        UPDATE locations SET folder_path = location_folder(r.pkid) WHERE pkid = r.pkid;
    END LOOP;
END
$$;

ALTER TABLE clearance_needs
    ALTER COLUMN needs_location SET NOT NULL,
    DROP CONSTRAINT clearance_needs_kind_id_fkey,
    ADD CONSTRAINT clearance_needs_kind FOREIGN KEY (kind_id, needs_location)
        REFERENCES clearance_kinds (pkid, needs_location) ON UPDATE CASCADE,
    ADD CONSTRAINT clearance_needs_location_fits_kind
        CHECK ((location_id IS NOT NULL) = needs_location);
CREATE INDEX ON clearance_needs (location_id) WHERE location_id IS NOT NULL;
