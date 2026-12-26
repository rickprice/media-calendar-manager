-- A place can be marked as needing no release (such as one the company owns), with why.
-- Videos that shoot there or use its footage still list it, as not needed, and nothing waits
-- for it. The people filmed there still need their own releases.
ALTER TABLE locations
    ADD COLUMN needs_no_release  BOOLEAN NOT NULL DEFAULT FALSE,
    ADD COLUMN no_release_reason TEXT NOT NULL DEFAULT '',
    ADD CONSTRAINT locations_reason_means_no_release
        CHECK (needs_no_release OR no_release_reason = '');

-- As before, plus 'not_needed'. Such a place shows no release, even if one was signed, so an
-- old one running out is no longer a problem either.
CREATE OR REPLACE VIEW location_release_status AS
SELECT l.pkid AS location_id, r.pkid AS release_id, r.signed_at, r.expires_at,
       CASE WHEN l.needs_no_release THEN 'not_needed'
            WHEN r.pkid IS NULL THEN 'missing'
            WHEN r.expires_at <= now() THEN 'expired' ELSE 'ok' END AS status
  FROM locations l
  LEFT JOIN LATERAL (SELECT x.pkid, x.signed_at, x.expires_at FROM location_releases x
                      WHERE x.location_id = l.pkid AND x.archived_at IS NULL
                        AND NOT l.needs_no_release
                      ORDER BY x.expires_at IS NULL DESC, x.expires_at DESC
                      LIMIT 1) r ON TRUE;

-- As before, except that a release that isn't needed holds nothing up.
CREATE OR REPLACE FUNCTION check_releases() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF (TG_OP = 'INSERT' OR OLD.state_id IS DISTINCT FROM NEW.state_id)
       AND EXISTS (SELECT 1 FROM workflow_states ws
                    WHERE ws.pkid = NEW.state_id AND ws.code IN ('scheduled', 'published'))
       AND EXISTS (SELECT 1 FROM video_releases r
                    WHERE r.video_id = NEW.video_id AND r.status NOT IN ('ok', 'not_needed')) THEN
        RAISE EXCEPTION 'a release this video needs is missing or expired; file it on the Releases screen first'
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END $$;
