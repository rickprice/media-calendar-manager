-- Signed paperwork found anywhere the scanner looks (docs/nas-layout.md, "Scanned paperwork").
-- The slate reader now reads PDFs too, so a signed release scanned into a calendar's folders
-- shows its paperwork label on its find, and a person may file it from there the way the
-- paperwork inbox files its scans. A filed find is done with: it is ignored (so every "open
-- find" filter skips it) and names the scan record that says where it went.

-- Whether a scan was filed, so a find can only name one that was.
ALTER TABLE paperwork_scans
    ADD COLUMN filed BOOLEAN GENERATED ALWAYS AS (filed_path IS NOT NULL) STORED,
    ADD CONSTRAINT paperwork_scans_pkid_filed UNIQUE (pkid, filed);

ALTER TABLE found_files
    ADD COLUMN filed_scan_id UUID,
    ADD COLUMN filed_scan_filed BOOLEAN NOT NULL DEFAULT TRUE
        CONSTRAINT found_files_filed_scan_filed_true CHECK (filed_scan_filed),
    ADD CONSTRAINT found_files_filed_scan_unique UNIQUE (filed_scan_id),
    ADD CONSTRAINT found_files_filed_scan_was_filed FOREIGN KEY (filed_scan_id, filed_scan_filed)
        REFERENCES paperwork_scans (pkid, filed),
    ADD CONSTRAINT found_files_filed_is_done
        CHECK (filed_scan_id IS NULL OR (ignored_at IS NOT NULL AND asset_id IS NULL));

COMMENT ON COLUMN paperwork_scans.path IS
    'Where the scan was read: the paperwork inbox, or a find in a calendar''s folders.';

-- A read that found nothing may be marked to be read again (the reader now reads PDFs, which
-- it used to pass over). The next read replaces it.
ALTER TABLE found_file_slates
    ADD COLUMN read_again BOOLEAN NOT NULL DEFAULT FALSE,
    ADD CONSTRAINT found_file_slates_read_again_empty CHECK (NOT read_again OR label IS NULL);
UPDATE found_file_slates s SET read_again = TRUE
  FROM found_files f
 WHERE f.pkid = s.found_file_id AND s.label IS NULL AND lower(f.path) LIKE '%.pdf';
