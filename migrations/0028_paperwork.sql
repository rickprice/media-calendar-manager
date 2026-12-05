-- Scanned paperwork filed by its label (docs/nas-layout.md, "Scanned paperwork"). The app
-- prints a field-label QR code on a release form, or on a cover sheet that names a folder; a
-- scanner drops the signed PDF in _company/paperwork/inbox/, and the server reads the code
-- (last page first) and files it: a release form becomes the person's or the place's signed
-- release, a folder label moves the PDF into its folder.

-- ===== Label numbers =====
-- field-label carries a whole number as the label's id. Every paperwork label gets one, set
-- once and never reused, and its kind; each kind's table below holds the rest. The number and
-- the kind together are the key, so a number names one thing of one kind.
CREATE TABLE paperwork_labels (
    pkid   UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    number BIGINT GENERATED ALWAYS AS IDENTITY CONSTRAINT paperwork_labels_number_unique UNIQUE,
    kind   TEXT NOT NULL CONSTRAINT paperwork_labels_kind_ok
           CHECK (kind IN ('talent_release', 'location_release', 'folder')),
    -- The label's timestamp, so every printed copy is the same.
    made_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT paperwork_labels_number_kind UNIQUE (number, kind)
);
SELECT audit_attach('paperwork_labels');

-- ===== Release forms, printed to be signed =====
-- What the form says it covers and for how long. Printed from the person's or the place's
-- page (when: paperwork_labels.made_at); a form isn't archived (one never signed costs nothing). Signed and scanned, it becomes
-- one release (talent_releases.form_number), dated the day it was scanned.
CREATE TABLE talent_release_forms (
    pkid             UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    number           BIGINT NOT NULL CONSTRAINT talent_release_forms_number_unique UNIQUE,
    kind             TEXT NOT NULL DEFAULT 'talent_release'
                     CONSTRAINT talent_release_forms_kind_ok CHECK (kind = 'talent_release'),
    talent_id        UUID NOT NULL REFERENCES talent(pkid),
    covers           TEXT NOT NULL CONSTRAINT talent_release_forms_covers_ok
                     CHECK (btrim(covers) <> ''),
    valid_for_months INTEGER CONSTRAINT talent_release_forms_months_ok
                     CHECK (valid_for_months BETWEEN 1 AND 1200),      -- NULL: never expires
    CONSTRAINT talent_release_forms_label FOREIGN KEY (number, kind)
        REFERENCES paperwork_labels (number, kind)
);
CREATE INDEX ON talent_release_forms (talent_id);
SELECT audit_attach('talent_release_forms');

CREATE TABLE location_release_forms (
    pkid             UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    number           BIGINT NOT NULL CONSTRAINT location_release_forms_number_unique UNIQUE,
    kind             TEXT NOT NULL DEFAULT 'location_release'
                     CONSTRAINT location_release_forms_kind_ok CHECK (kind = 'location_release'),
    location_id      UUID NOT NULL REFERENCES locations(pkid),
    holder           TEXT NOT NULL CONSTRAINT location_release_forms_holder_ok
                     CHECK (btrim(holder) <> '' AND length(holder) <= 200),
    covers           TEXT NOT NULL CONSTRAINT location_release_forms_covers_ok
                     CHECK (btrim(covers) <> ''),
    valid_for_months INTEGER CONSTRAINT location_release_forms_months_ok
                     CHECK (valid_for_months BETWEEN 1 AND 1200),
    CONSTRAINT location_release_forms_label FOREIGN KEY (number, kind)
        REFERENCES paperwork_labels (number, kind)
);
CREATE INDEX ON location_release_forms (location_id);
SELECT audit_attach('location_release_forms');

-- A release filed from a scanned form names it; one form makes one release, so a second scan
-- of the same paper is caught.
ALTER TABLE talent_releases
    ADD COLUMN form_number BIGINT
        CONSTRAINT talent_releases_form_unique UNIQUE
        REFERENCES talent_release_forms (number);
ALTER TABLE location_releases
    ADD COLUMN form_number BIGINT
        CONSTRAINT location_releases_form_unique UNIQUE
        REFERENCES location_release_forms (number);

-- ===== Folder labels =====
-- A cover sheet for any other paperwork (receipts, contracts, permits): scanned with it, it
-- moves the PDF into its folder below the file root. Used again and again; admins keep them.
CREATE TABLE paperwork_folders (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    number      BIGINT NOT NULL CONSTRAINT paperwork_folders_number_unique UNIQUE,
    kind        TEXT NOT NULL DEFAULT 'folder'
                CONSTRAINT paperwork_folders_kind_ok CHECK (kind = 'folder'),
    name        TEXT NOT NULL CONSTRAINT paperwork_folders_name_ok
                CHECK (btrim(name) <> '' AND length(name) <= 200),
    folder_path TEXT NOT NULL CONSTRAINT paperwork_folders_folder_ok
                CHECK (is_relative_path(folder_path)),
    -- Never back into the inbox, where it would be read again.
    CONSTRAINT paperwork_folders_not_inbox CHECK (NOT (folder_path = '_company/paperwork/inbox'
        OR starts_with(folder_path, '_company/paperwork/inbox/'))),
    archived_at TIMESTAMPTZ,
    CONSTRAINT paperwork_folders_label FOREIGN KEY (number, kind)
        REFERENCES paperwork_labels (number, kind)
);
CREATE UNIQUE INDEX paperwork_folders_name_unique ON paperwork_folders (lower(name))
    WHERE archived_at IS NULL;
SELECT audit_attach('paperwork_folders');

-- ===== What the server made of each scan =====
-- One row per PDF it read in the inbox (a file changed since is read again). Either it was
-- filed (where to, and the label that said so) or it is still in the inbox and why.
CREATE TABLE paperwork_scans (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    path        TEXT NOT NULL CONSTRAINT paperwork_scans_path_ok CHECK (is_relative_path(path)),
    modified_at TIMESTAMPTZ NOT NULL,
    read_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    number      BIGINT REFERENCES paperwork_labels (number),
    page        INTEGER CONSTRAINT paperwork_scans_page_ok CHECK (page > 0),
    filed_path  TEXT CONSTRAINT paperwork_scans_filed_path_ok CHECK (is_relative_path(filed_path)),
    problem     TEXT CONSTRAINT paperwork_scans_problem_ok CHECK (btrim(problem) <> ''),
    CONSTRAINT paperwork_scans_once UNIQUE (path, modified_at),
    CONSTRAINT paperwork_scans_one_outcome CHECK (num_nonnulls(filed_path, problem) = 1),
    CONSTRAINT paperwork_scans_filed_by_label CHECK (filed_path IS NULL OR number IS NOT NULL),
    CONSTRAINT paperwork_scans_label_has_page CHECK (number IS NULL OR page IS NOT NULL)
);
CREATE INDEX ON paperwork_scans (read_at DESC);
SELECT audit_attach('paperwork_scans');
