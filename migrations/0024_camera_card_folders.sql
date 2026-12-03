-- MXF cameras write their clips inside a fixed card layout, next to folders that hold no
-- footage: the camera's own metadata, thumbnails, low-resolution proxies and voice memos. The
-- scanner should skip those (a folder rule with no kind), so a copied card lists only its
-- clips. The clips themselves need no rule: they take the kind of the nearest folder above
-- them (`shoots` -> A-roll), like any other camera's files.
--
--   Sony XDCAM / XAVC (FX6, FX9, PXW…): XDROOT/Clip/*.MXF are the clips.
--   Panasonic P2: CONTENTS/VIDEO/*.MXF and CONTENTS/AUDIO/*.MXF are the clips.
--   Canon XF keeps its metadata beside each clip, so there is no folder to skip.
--
-- Folder names are matched exactly, so they keep the camera's own capitals. An admin can
-- change or archive any of these under Admin > File folders; a folder someone already added
-- by hand is left as it is.

SELECT set_config('app.request_id', gen_random_uuid()::text, true);

INSERT INTO found_file_folders (folder, kind_id)
VALUES ('XDROOT/General',  NULL),
       ('XDROOT/Sub',      NULL),
       ('XDROOT/Edit',     NULL),
       ('XDROOT/Take',     NULL),
       ('XDROOT/Thmbnl',   NULL),
       ('CONTENTS/CLIP',   NULL),
       ('CONTENTS/ICON',   NULL),
       ('CONTENTS/PROXY',  NULL),
       ('CONTENTS/VOICE',  NULL)
ON CONFLICT (folder) WHERE archived_at IS NULL DO NOTHING;
