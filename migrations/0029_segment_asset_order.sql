-- The order of a segment's assets. The starter Kdenlive project lays a segment's assets end to
-- end on each track in this order (two B-roll clips on V2 follow each other), so the editor
-- starts from the rundown the producer planned. Library segments carry an order too, and it
-- comes along when one is copied into a video.
--
-- A position is a whole number from 1, one per live use in a segment (archived uses keep
-- theirs and no longer count), like segments.position within a video. The check is deferred
-- so two uses can swap places in one transaction.

SELECT set_config('app.request_id', gen_random_uuid()::text, true);

-- Existing uses keep the order the starter project already gave them: by asset kind, then name.
ALTER TABLE segment_assets ADD COLUMN position INT;
UPDATE segment_assets x
   SET position = o.n
  FROM (SELECT sa.pkid,
               row_number() OVER (PARTITION BY sa.segment_id
                                  ORDER BY sa.archived_at IS NOT NULL, k.sort_order,
                                           lower(a.name), sa.pkid) AS n
          FROM segment_assets sa
          JOIN assets a ON a.pkid = sa.asset_id
          JOIN asset_kinds k ON k.pkid = a.kind_id) o
 WHERE o.pkid = x.pkid;
ALTER TABLE segment_assets
    ALTER COLUMN position SET NOT NULL,
    ADD CONSTRAINT segment_assets_position_ok CHECK (position > 0),
    ADD CONSTRAINT segment_assets_position_unique
        EXCLUDE USING gist (segment_id WITH =, position WITH =)
        WHERE (archived_at IS NULL) DEFERRABLE INITIALLY DEFERRED;

ALTER TABLE segment_template_assets ADD COLUMN position INT;
UPDATE segment_template_assets x
   SET position = o.n
  FROM (SELECT ta.pkid,
               row_number() OVER (PARTITION BY ta.segment_template_id
                                  ORDER BY ta.archived_at IS NOT NULL, k.sort_order,
                                           lower(a.name), ta.pkid) AS n
          FROM segment_template_assets ta
          JOIN assets a ON a.pkid = ta.asset_id
          JOIN asset_kinds k ON k.pkid = a.kind_id) o
 WHERE o.pkid = x.pkid;
ALTER TABLE segment_template_assets
    ALTER COLUMN position SET NOT NULL,
    ADD CONSTRAINT segment_template_assets_position_ok CHECK (position > 0),
    ADD CONSTRAINT segment_template_assets_position_unique
        EXCLUDE USING gist (segment_template_id WITH =, position WITH =)
        WHERE (archived_at IS NULL) DEFERRABLE INITIALLY DEFERRED;
