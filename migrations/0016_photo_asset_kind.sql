-- Photos get their own asset kind, apart from logos and designed graphics: stills from a shoot,
-- headshots, photos of places, licensed photos. See docs/nas-layout.md for where they live on
-- the NAS (a shoot's stills/, library/photos/, an episode's media/photos/).

-- Migrations run with no signed-in user, so the audit log records the seed as the server's.
SELECT set_config('app.request_id', gen_random_uuid()::text, true);

INSERT INTO asset_kinds (code, label, sort_order) VALUES ('photo', 'Photo', 45);
