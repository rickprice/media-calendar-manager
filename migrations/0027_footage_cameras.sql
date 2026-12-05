-- Which camera or recorder made each file (docs/nas-layout.md, "Which camera made it"). The
-- slate reader also reads what a file says about the device that made it: the make, model and
-- serial number a camera writes into a photo's EXIF, into the XML file it keeps beside each
-- clip, or into a video's or sound file's tags. That is matched to the company's gear, so
-- footage names the piece of equipment it came from.

-- ===== The asset's camera =====
ALTER TABLE assets ADD COLUMN camera_id UUID REFERENCES equipment_items(pkid);
CREATE INDEX ON assets (camera_id) WHERE camera_id IS NOT NULL;

-- ===== What a found file says made it =====
-- One row once the reader has looked; all empty when the file says nothing.
CREATE TABLE found_file_cameras (
    found_file_id UUID PRIMARY KEY REFERENCES found_files(pkid),
    read_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    make          TEXT CONSTRAINT found_file_cameras_make_ok
                       CHECK (btrim(make) <> '' AND length(make) <= 200),
    model         TEXT CONSTRAINT found_file_cameras_model_ok
                       CHECK (btrim(model) <> '' AND length(model) <= 200),
    serial_number TEXT CONSTRAINT found_file_cameras_serial_ok
                       CHECK (btrim(serial_number) <> '' AND length(serial_number) <= 200)
);
CREATE INDEX ON found_file_cameras (lower(serial_number)) WHERE serial_number IS NOT NULL;
SELECT audit_attach('found_file_cameras');

-- The parts of a model name that tell models apart: the words with a digit in them, lower
-- case. 'ILME-FX3' and 'Sony FX3' share {fx3}; 'Canon EOS R5' and 'R5' share {r5}.
CREATE FUNCTION model_tokens(name TEXT) RETURNS TEXT[]
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE AS $$
    SELECT coalesce(array_agg(DISTINCT t), '{}')
      FROM regexp_split_to_table(lower(name), '[^a-z0-9]+') t
     WHERE t ~ '[0-9]' AND length(t) >= 2
$$;

-- ===== The piece of gear each find came from =====
-- Worked out afresh every time, so a serial typed into the gear later, or a shoot's packing
-- list finished later, still matches:
--   1. the one live piece of gear with the serial number the file carries; else
--   2. the one piece packed for the find's shoot (by slate) whose model name shares a model
--      word with the file's model ('Sony FX3' for 'ILME-FX3').
-- Two pieces that fit equally match neither: a person picks.
CREATE VIEW found_file_camera_matches AS
SELECT c.found_file_id,
       coalesce(by_serial.item_id, by_model.item_id) AS camera_id,
       by_serial.item_id IS NOT NULL AS by_serial
  FROM found_file_cameras c
  LEFT JOIN LATERAL (
        SELECT (array_agg(i.pkid))[1] AS item_id
          FROM equipment_items i
         WHERE i.archived_at IS NULL AND lower(i.serial_number) = lower(c.serial_number)
        HAVING count(*) = 1) by_serial ON c.serial_number IS NOT NULL
  LEFT JOIN LATERAL (
        SELECT (array_agg(DISTINCT pi.item_id))[1] AS item_id
          FROM found_file_shoots s
          JOIN packages p ON p.appointment_id = s.appointment_id AND p.archived_at IS NULL
          JOIN package_items pi ON pi.package_id = p.pkid AND pi.archived_at IS NULL
          JOIN equipment_items i ON i.pkid = pi.item_id AND i.archived_at IS NULL
          JOIN equipment_models m ON m.pkid = i.model_id
         WHERE s.found_file_id = c.found_file_id
           AND model_tokens(m.name) && model_tokens(c.model)
        HAVING count(DISTINCT pi.item_id) = 1) by_model
       ON by_serial.item_id IS NULL AND c.model IS NOT NULL
 WHERE coalesce(by_serial.item_id, by_model.item_id) IS NOT NULL;
