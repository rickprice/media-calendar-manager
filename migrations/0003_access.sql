-- Stage 1: access. Groups, screens, roles with per-screen permissions, company-wide grants and
-- the effective_access view. Calendar and channel grants and auditor calendars come with
-- calendars and channels in stage 4; they add branches to effective_access without changing
-- its columns, so the Rust access check stays as it is.

CREATE TABLE groups (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name        TEXT NOT NULL CHECK (btrim(name) <> ''),
    archived_at TIMESTAMPTZ
);
CREATE UNIQUE INDEX ON groups (lower(name)) WHERE archived_at IS NULL;

CREATE TABLE group_members (                   -- dated: who was in which group, when
    pkid       UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    group_id   UUID NOT NULL REFERENCES groups(pkid),
    user_id    UUID NOT NULL REFERENCES users(pkid),
    starts_at  TIMESTAMPTZ NOT NULL,
    ends_at    TIMESTAMPTZ,
    employment TSTZRANGE NOT NULL,             -- copy of the person's employment
    CONSTRAINT group_members_dates_ok CHECK (ends_at IS NULL OR ends_at > starts_at),
    FOREIGN KEY (user_id, employment) REFERENCES users (pkid, employment) ON UPDATE CASCADE,
    CONSTRAINT group_members_inside_employment
        CHECK (employment @> tstzrange(starts_at, ends_at, '[)')),
    CONSTRAINT group_members_no_overlap EXCLUDE USING gist
        (group_id WITH =, user_id WITH =, tstzrange(starts_at, ends_at, '[)') WITH &&)
);
CREATE INDEX ON group_members (user_id);
CREATE INDEX ON group_members (group_id);

-- Access is per screen. Most screens show one calendar's work; company-wide ones (gear,
-- crews, rooms, workflows) belong to no calendar, so only a company-wide grant reaches them.
-- Managing users, calendars, channels, groups, roles and grants is not a screen: only admins.
CREATE TABLE screens (
    pkid            UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    code            TEXT NOT NULL UNIQUE,   -- the app checks access by this code
    label           TEXT NOT NULL,
    sort_order      INT  NOT NULL,
    is_active       BOOLEAN NOT NULL DEFAULT TRUE,
    is_company_wide BOOLEAN NOT NULL DEFAULT FALSE
);
INSERT INTO screens (code, label, sort_order, is_company_wide) VALUES
    ('series', 'Series', 10, FALSE),             ('videos', 'Videos', 20, FALSE),
    ('segments', 'Rundown', 30, FALSE),          ('assets', 'Assets', 40, FALSE),
    ('publications', 'Publishing', 50, FALSE),   ('milestones', 'Milestones', 60, FALSE),
    ('appointments', 'Appointments', 70, FALSE), ('shoot_needs', 'Shoot needs', 75, FALSE),
    ('packages', 'Packing', 80, FALSE),          ('templates', 'Templates', 90, FALSE),
    ('releases', 'Releases', 95, FALSE),         ('audit_log', 'History', 100, FALSE),
    ('equipment', 'Equipment', 110, TRUE),       ('kits', 'Kits', 120, TRUE),
    ('crews', 'Crews', 130, TRUE),               ('resources', 'Rooms and studios', 140, TRUE),
    ('vendors', 'Vendors', 145, TRUE),           ('talent', 'Talent', 147, TRUE),
    ('workflows', 'Workflows', 150, TRUE);

CREATE TABLE roles (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name        TEXT NOT NULL CHECK (btrim(name) <> ''),   -- 'Editor', 'Gear manager'
    archived_at TIMESTAMPTZ
);
CREATE UNIQUE INDEX ON roles (lower(name)) WHERE archived_at IS NULL;

-- One row per screen the role can use. Having the row is the view permission, so a role can
-- never insert, modify or delete on a screen it cannot see. 'Delete' archives and restores:
-- nothing is ever deleted. Taking a screen away from a role archives its row.
CREATE TABLE role_permissions (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    role_id     UUID NOT NULL REFERENCES roles(pkid),
    screen_id   UUID NOT NULL REFERENCES screens(pkid),
    can_insert  BOOLEAN NOT NULL DEFAULT FALSE,
    can_modify  BOOLEAN NOT NULL DEFAULT FALSE,
    can_delete  BOOLEAN NOT NULL DEFAULT FALSE,
    archived_at TIMESTAMPTZ
);
CREATE UNIQUE INDEX ON role_permissions (role_id, screen_id) WHERE archived_at IS NULL;

-- A group holds a role across the whole company, from a start to an optional end. The same
-- role twice for the same group at overlapping times is refused.
CREATE TABLE company_grants (
    pkid      UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    group_id  UUID NOT NULL REFERENCES groups(pkid),
    role_id   UUID NOT NULL REFERENCES roles(pkid),
    starts_at TIMESTAMPTZ NOT NULL,
    ends_at   TIMESTAMPTZ,
    CONSTRAINT company_grants_dates_ok CHECK (ends_at IS NULL OR ends_at > starts_at),
    CONSTRAINT company_grants_no_overlap EXCLUDE USING gist
        (group_id WITH =, role_id WITH =, tstzrange(starts_at, ends_at, '[)') WITH &&)
);
CREATE INDEX ON company_grants (group_id);

-- ===== Effective access =====
-- One row per screen a person can use, where, what they may do there, and when (valid = the
-- overlap of their employment, their assignment or group membership, and the grant).
-- calendar_id NULL = everywhere; channel_id NULL = the whole calendar. Several rows can cover
-- the same screen and place: a permission holds if any of them gives it. Archived groups,
-- roles and permission rows give nothing. Auditors get rows from auditor_calendars (stage 4).
CREATE VIEW effective_access AS
SELECT sr.user_id, NULL::uuid AS calendar_id, NULL::uuid AS channel_id, s.code AS screen,
       TRUE AS can_insert, TRUE AS can_modify, TRUE AS can_delete,
       tstzrange(sr.starts_at, sr.ends_at, '[)') * u.employment AS valid
  FROM system_roles sr
  JOIN users u              ON u.pkid = sr.user_id
  CROSS JOIN screens s                                 -- admins: every screen, everywhere
 WHERE sr.role = 'admin'
UNION ALL
SELECT gm.user_id, NULL, NULL, s.code, rp.can_insert, rp.can_modify, rp.can_delete,
       tstzrange(gm.starts_at, gm.ends_at, '[)') * tstzrange(g.starts_at, g.ends_at, '[)')
         * u.employment
  FROM company_grants g
  JOIN groups gr            ON gr.pkid = g.group_id    AND gr.archived_at IS NULL
  JOIN group_members gm     ON gm.group_id = g.group_id
  JOIN roles r              ON r.pkid = g.role_id      AND r.archived_at IS NULL
  JOIN users u              ON u.pkid = gm.user_id
  JOIN role_permissions rp  ON rp.role_id = g.role_id  AND rp.archived_at IS NULL
  JOIN screens s            ON s.pkid = rp.screen_id;
