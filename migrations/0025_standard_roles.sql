-- The standard roles of a video production company, so a new installation starts with the
-- usual jobs already set up (docs/roles.md). They are ordinary roles: an admin can rename,
-- change or archive any of them under Admin > Roles.
--
-- Starter groups come with them, one per department, each holding its roles company-wide
-- from now on. A group starts with no members: an admin adds people under Admin > Groups.
-- With more than one calendar, an admin can end a company-wide grant and grant the role on
-- one calendar instead.
--
-- Two kinds of role (docs/roles.md, "Where to grant a role"):
--   Calendar roles cover one calendar's work. Grant them on a calendar (or company-wide for
--   every calendar). Channel manager can also be granted on one channel.
--   Company roles look after things shared by every calendar: gear, crews, rooms, vendors,
--   talent, locations and workflows. Those screens belong to no calendar, so grant these
--   roles company-wide; on a calendar grant their company screens give nothing.
--
-- Admin and Auditor are not here: they are system roles (Admin > Users), not screen roles.
--
-- Permissions: v = view, i = insert, m = modify, d = delete (archive). A role or group that
-- an admin already made with the same name is left exactly as it is, and gets no grants here.

SELECT set_config('app.request_id', gen_random_uuid()::text, true);

WITH standard (name, description) AS (VALUES
    ('Producer',
     'Runs a calendar''s shows end to end: plans series and videos, schedules, publishes and reads the history. Sees the company''s gear, crews, rooms, vendors, talent and locations when granted company-wide.'),
    ('Production coordinator',
     'Schedules shoots: appointments, shoot needs, packing lists, milestones and the releases each video needs.'),
    ('Writer',
     'Writes the rundown: adds and changes segments, and sees the videos, assets and milestones around them.'),
    ('Video editor',
     'Cuts the videos: manages assets and found files, updates segments, moves videos on and makes starter Kdenlive projects.'),
    ('Assistant editor',
     'Ingests and logs footage: uploads to shoots, adds and matches found files, and adds assets.'),
    ('Graphic designer',
     'Makes thumbnails, titles and graphics: adds and changes assets, and sees the videos they are for.'),
    ('Camera operator',
     'Shoots: sees their appointments, packing and kit, checks gear out and in, uploads footage and files signed releases on set.'),
    ('Channel manager',
     'Publishes: schedules and changes publications on the channels they are granted, and sees the videos and assets going out.'),
    ('Clearances coordinator',
     'Clears rights: tracks the releases and clearances each video needs and files the signed forms.'),
    ('Viewer',
     'Read only: sees every screen it is granted and changes nothing. Not the history; that is for producers and auditors.'),
    ('Gear manager',
     'Company role: looks after equipment, kits and rentals, and packs and checks gear out and in on every calendar.'),
    ('Resource manager',
     'Company role: looks after crews, rooms and studios, and vendors.'),
    ('Talent coordinator',
     'Company role: keeps the talent list, books talent into shoots and files their signed releases.'),
    ('Location manager',
     'Company role: keeps the locations list and their signed location releases.'),
    ('Workflow designer',
     'Company role: builds and publishes workflows and keeps the video and segment templates.')
),
added AS (
    INSERT INTO roles (name, description)
    SELECT s.name, s.description
      FROM standard s
     WHERE NOT EXISTS (SELECT 1 FROM roles r
                        WHERE lower(r.name) = lower(s.name) AND r.archived_at IS NULL)
    RETURNING pkid, name
),
perms (role, screen, can) AS (VALUES
    -- Producer: every calendar screen, plus the history; company screens to look at.
    ('Producer', 'series', 'vimd'),          ('Producer', 'videos', 'vimd'),
    ('Producer', 'segments', 'vimd'),        ('Producer', 'assets', 'vimd'),
    ('Producer', 'found_files', 'vm'),       ('Producer', 'publications', 'vimd'),
    ('Producer', 'milestones', 'vimd'),      ('Producer', 'appointments', 'vimd'),
    ('Producer', 'shoot_needs', 'vimd'),     ('Producer', 'packages', 'vimd'),
    ('Producer', 'templates', 'vimd'),       ('Producer', 'releases', 'vimd'),
    ('Producer', 'audit_log', 'v'),
    ('Producer', 'equipment', 'v'),          ('Producer', 'kits', 'v'),
    ('Producer', 'crews', 'v'),              ('Producer', 'resources', 'v'),
    ('Producer', 'vendors', 'v'),            ('Producer', 'talent', 'vim'),
    ('Producer', 'locations', 'vim'),        ('Producer', 'workflows', 'v'),

    ('Production coordinator', 'series', 'v'),        ('Production coordinator', 'videos', 'v'),
    ('Production coordinator', 'segments', 'v'),      ('Production coordinator', 'assets', 'v'),
    ('Production coordinator', 'publications', 'v'),  ('Production coordinator', 'milestones', 'vim'),
    ('Production coordinator', 'appointments', 'vimd'),
    ('Production coordinator', 'shoot_needs', 'vimd'),
    ('Production coordinator', 'packages', 'vimd'),   ('Production coordinator', 'templates', 'v'),
    ('Production coordinator', 'releases', 'vim'),
    ('Production coordinator', 'equipment', 'v'),     ('Production coordinator', 'kits', 'v'),
    ('Production coordinator', 'crews', 'v'),         ('Production coordinator', 'resources', 'v'),
    ('Production coordinator', 'vendors', 'v'),       ('Production coordinator', 'talent', 'v'),
    ('Production coordinator', 'locations', 'v'),

    ('Writer', 'series', 'v'),               ('Writer', 'videos', 'v'),
    ('Writer', 'segments', 'vimd'),          ('Writer', 'assets', 'v'),
    ('Writer', 'milestones', 'v'),           ('Writer', 'appointments', 'v'),
    ('Writer', 'templates', 'v'),

    ('Video editor', 'series', 'v'),         ('Video editor', 'videos', 'vm'),
    ('Video editor', 'segments', 'vm'),      ('Video editor', 'assets', 'vimd'),
    ('Video editor', 'found_files', 'vm'),   ('Video editor', 'publications', 'v'),
    ('Video editor', 'milestones', 'vm'),    ('Video editor', 'appointments', 'v'),
    ('Video editor', 'releases', 'v'),       ('Video editor', 'templates', 'v'),

    ('Assistant editor', 'series', 'v'),     ('Assistant editor', 'videos', 'v'),
    ('Assistant editor', 'segments', 'v'),   ('Assistant editor', 'assets', 'vim'),
    ('Assistant editor', 'found_files', 'vm'), ('Assistant editor', 'milestones', 'v'),
    ('Assistant editor', 'appointments', 'vm'),

    ('Graphic designer', 'series', 'v'),     ('Graphic designer', 'videos', 'v'),
    ('Graphic designer', 'segments', 'v'),   ('Graphic designer', 'assets', 'vim'),
    ('Graphic designer', 'milestones', 'v'),

    ('Camera operator', 'videos', 'v'),      ('Camera operator', 'segments', 'v'),
    ('Camera operator', 'assets', 'v'),      ('Camera operator', 'appointments', 'vm'),
    ('Camera operator', 'shoot_needs', 'v'), ('Camera operator', 'packages', 'vm'),
    ('Camera operator', 'releases', 'v'),
    ('Camera operator', 'equipment', 'v'),   ('Camera operator', 'kits', 'v'),
    ('Camera operator', 'talent', 'vi'),     ('Camera operator', 'locations', 'vi'),

    ('Channel manager', 'series', 'v'),      ('Channel manager', 'videos', 'v'),
    ('Channel manager', 'assets', 'v'),      ('Channel manager', 'publications', 'vimd'),
    ('Channel manager', 'milestones', 'v'),  ('Channel manager', 'releases', 'v'),

    ('Clearances coordinator', 'series', 'v'),    ('Clearances coordinator', 'videos', 'v'),
    ('Clearances coordinator', 'segments', 'v'),  ('Clearances coordinator', 'assets', 'v'),
    ('Clearances coordinator', 'appointments', 'v'),
    ('Clearances coordinator', 'releases', 'vimd'),
    ('Clearances coordinator', 'talent', 'vim'),  ('Clearances coordinator', 'locations', 'vim'),

    ('Viewer', 'series', 'v'),               ('Viewer', 'videos', 'v'),
    ('Viewer', 'segments', 'v'),             ('Viewer', 'assets', 'v'),
    ('Viewer', 'found_files', 'v'),          ('Viewer', 'publications', 'v'),
    ('Viewer', 'milestones', 'v'),           ('Viewer', 'appointments', 'v'),
    ('Viewer', 'shoot_needs', 'v'),          ('Viewer', 'packages', 'v'),
    ('Viewer', 'templates', 'v'),            ('Viewer', 'releases', 'v'),
    ('Viewer', 'equipment', 'v'),            ('Viewer', 'kits', 'v'),
    ('Viewer', 'crews', 'v'),                ('Viewer', 'resources', 'v'),
    ('Viewer', 'vendors', 'v'),              ('Viewer', 'talent', 'v'),
    ('Viewer', 'locations', 'v'),            ('Viewer', 'workflows', 'v'),

    ('Gear manager', 'equipment', 'vimd'),   ('Gear manager', 'kits', 'vimd'),
    ('Gear manager', 'vendors', 'vim'),      ('Gear manager', 'packages', 'vimd'),
    ('Gear manager', 'shoot_needs', 'v'),    ('Gear manager', 'appointments', 'v'),

    ('Resource manager', 'crews', 'vimd'),   ('Resource manager', 'resources', 'vimd'),
    ('Resource manager', 'vendors', 'vimd'), ('Resource manager', 'equipment', 'v'),
    ('Resource manager', 'kits', 'v'),       ('Resource manager', 'appointments', 'v'),
    ('Resource manager', 'shoot_needs', 'v'),

    ('Talent coordinator', 'talent', 'vimd'),     ('Talent coordinator', 'locations', 'v'),
    ('Talent coordinator', 'appointments', 'vim'),
    ('Talent coordinator', 'releases', 'v'),      ('Talent coordinator', 'videos', 'v'),
    ('Talent coordinator', 'series', 'v'),

    ('Location manager', 'locations', 'vimd'),    ('Location manager', 'resources', 'v'),
    ('Location manager', 'appointments', 'v'),    ('Location manager', 'releases', 'v'),

    ('Workflow designer', 'workflows', 'vimd'),   ('Workflow designer', 'templates', 'vimd'),
    ('Workflow designer', 'series', 'v'),         ('Workflow designer', 'videos', 'v'),
    ('Workflow designer', 'segments', 'v')
),
added_permissions AS (
    INSERT INTO role_permissions (role_id, screen_id, can_insert, can_modify, can_delete)
    SELECT a.pkid, s.pkid, p.can LIKE '%i%', p.can LIKE '%m%', p.can LIKE '%d%'
      FROM perms p
      JOIN added a   ON a.name = p.role
      JOIN screens s ON s.code = p.screen
),
starter_groups (name, description) AS (VALUES
    ('Producers',         'Producers. Holds Producer.'),
    ('Production office', 'Coordinators who schedule shoots, book talent and locations and clear rights. Holds Production coordinator, Clearances coordinator, Talent coordinator and Location manager.'),
    ('Writers',           'Writers. Holds Writer.'),
    ('Post-production',   'Video editors. Holds Video editor and Assistant editor.'),
    ('Assistant editors', 'Assistant editors. Holds Assistant editor.'),
    ('Graphics',          'Graphic designers. Holds Graphic designer.'),
    ('Camera crew',       'Camera operators. Holds Camera operator.'),
    ('Social team',       'Channel managers who publish. Holds Channel manager.'),
    ('Gear room',         'Looks after equipment, kits and rentals. Holds Gear manager.'),
    ('Operations',        'Looks after crews, rooms, vendors and workflows. Holds Resource manager and Workflow designer.'),
    ('Viewers',           'Read-only access for clients and sponsors. Holds Viewer.')
),
added_groups AS (
    INSERT INTO groups (name, description)
    SELECT g.name, g.description
      FROM starter_groups g
     WHERE NOT EXISTS (SELECT 1 FROM groups x
                        WHERE lower(x.name) = lower(g.name) AND x.archived_at IS NULL)
    RETURNING pkid, name
),
group_roles (grp, role) AS (VALUES
    ('Producers', 'Producer'),
    ('Production office', 'Production coordinator'), ('Production office', 'Clearances coordinator'),
    ('Production office', 'Talent coordinator'),     ('Production office', 'Location manager'),
    ('Writers', 'Writer'),
    ('Post-production', 'Video editor'),             ('Post-production', 'Assistant editor'),
    ('Assistant editors', 'Assistant editor'),
    ('Graphics', 'Graphic designer'),
    ('Camera crew', 'Camera operator'),
    ('Social team', 'Channel manager'),
    ('Gear room', 'Gear manager'),
    ('Operations', 'Resource manager'),              ('Operations', 'Workflow designer'),
    ('Viewers', 'Viewer')
)
INSERT INTO company_grants (group_id, role_id, starts_at)
SELECT g.pkid, a.pkid, now()
  FROM group_roles gr
  JOIN added_groups g ON g.name = gr.grp
  JOIN added a        ON a.name = gr.role;
