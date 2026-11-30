-- Stage 2: the CRUD toolkit. Saved list views and their filters, plus Markdown descriptions on
-- groups and roles. See docs/data-model.md, "Building the screens".

-- Every list screen in the app, so a saved view can only name a list that exists. A list is not
-- the same thing as a screen: admin lists (users, groups, roles, grants) belong to no screen,
-- and one screen may later show more than one list. Access to a list is checked in Rust, by
-- the list's own code; this table only keeps the names honest.
CREATE TABLE lists (
    pkid      UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    code      TEXT NOT NULL UNIQUE CHECK (code ~ '^[a-z][a-z0-9_]{0,62}$'),
    label     TEXT NOT NULL CHECK (btrim(label) <> ''),
    is_active BOOLEAN NOT NULL DEFAULT TRUE
);
INSERT INTO lists (code, label) VALUES
    ('users', 'Users'),
    ('groups', 'Groups'),
    ('roles', 'Roles'),
    ('company_grants', 'Grants'),
    ('audit_events', 'Activity');

-- True when no element repeats and none is NULL.
CREATE FUNCTION is_distinct_array(a TEXT[]) RETURNS boolean LANGUAGE sql IMMUTABLE AS
    $$ SELECT count(x) = cardinality(a) AND count(x) = count(DISTINCT x) FROM unnest(a) AS x $$;

-- True when every element is a column key: lower case letters, digits and underscores.
CREATE FUNCTION are_column_keys(a TEXT[]) RETURNS boolean LANGUAGE sql IMMUTABLE AS
    $$ SELECT bool_and(x ~ '^[a-z][a-z0-9_]{0,62}$') IS NOT FALSE FROM unnest(a) AS x $$;

-- A named way of looking at one list: which of its columns show and in what order (the rest
-- are hidden), the sort, and the filters (in list_view_filters). Nobody can add a column: keys
-- are checked against the list's columns in Rust, and a key the code no longer has is skipped.
-- A view is personal (owner_user_id set, seen only by its owner) or shared (NULL: the
-- company's, offered to everyone who can open the list, kept by admins). Neither ever widens
-- access: a list shows only what the viewer may see. Which view opens first: the person's own
-- default, else the shared default, else the list's built-in columns.
CREATE TABLE list_views (
    pkid          UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    owner_user_id UUID REFERENCES users(pkid),        -- NULL = shared with everyone
    list_code     TEXT NOT NULL REFERENCES lists(code),
    name          TEXT NOT NULL CHECK (btrim(name) <> '' AND length(name) <= 100),
    is_default    BOOLEAN NOT NULL DEFAULT FALSE,     -- opens first (for its owner, or for all)
    columns       TEXT[] NOT NULL,                    -- shown columns, in order
    sort_keys     TEXT[] NOT NULL DEFAULT '{}',       -- sort by these, in order
    sort_desc     BOOLEAN[] NOT NULL DEFAULT '{}',    -- one flag per sort key
    archived_at   TIMESTAMPTZ,
    CONSTRAINT list_views_columns_ok CHECK (cardinality(columns) BETWEEN 1 AND 60
        AND is_distinct_array(columns) AND are_column_keys(columns)),
    CONSTRAINT list_views_sort_ok CHECK (cardinality(sort_keys) = cardinality(sort_desc)
        AND cardinality(sort_keys) <= 5 AND array_position(sort_desc, NULL) IS NULL
        AND is_distinct_array(sort_keys) AND are_column_keys(sort_keys)),
    -- An archived view is gone from every menu, so it can't still be someone's default.
    CONSTRAINT list_views_archived_not_default CHECK (archived_at IS NULL OR NOT is_default)
);
-- One live name per owner and list; shared views (owner NULL) count as one owner.
CREATE UNIQUE INDEX list_views_name_unique ON list_views (owner_user_id, list_code, lower(name))
    NULLS NOT DISTINCT WHERE archived_at IS NULL;
-- At most one default per owner and list, and one shared default per list.
CREATE UNIQUE INDEX list_views_one_default ON list_views (owner_user_id, list_code)
    NULLS NOT DISTINCT WHERE is_default AND archived_at IS NULL;
CREATE INDEX ON list_views (list_code, owner_user_id) WHERE archived_at IS NULL;

-- One filter on a view; all of a view's live filters apply together. Values are kept as text
-- and bound as parameters after Rust parses them for the column's type, never pasted into SQL.
-- Times are stored in UTC (RFC 3339); 'within the last / next' stores a number of days.
-- Changing a view's filters archives the old rows and adds new ones.
CREATE TABLE list_view_filters (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    view_id     UUID NOT NULL REFERENCES list_views(pkid),
    position    INT NOT NULL CHECK (position BETWEEN 0 AND 49),  -- order shown on the page
    column_key  TEXT NOT NULL CHECK (column_key ~ '^[a-z][a-z0-9_]{0,62}$'),
    op          TEXT NOT NULL CHECK (op IN ('eq', 'ne', 'lt', 'le', 'gt', 'ge', 'contains',
                    'starts_with', 'in', 'between', 'within_last', 'within_next',
                    'is_empty', 'not_empty')),
    vals        TEXT[] NOT NULL DEFAULT '{}',
    archived_at TIMESTAMPTZ,
    CONSTRAINT list_view_filters_vals_ok CHECK (array_position(vals, NULL) IS NULL AND
        CASE op WHEN 'is_empty' THEN cardinality(vals) = 0
                WHEN 'not_empty' THEN cardinality(vals) = 0
                WHEN 'between' THEN cardinality(vals) = 2
                WHEN 'in' THEN cardinality(vals) BETWEEN 1 AND 100
                ELSE cardinality(vals) = 1 END)
);
CREATE UNIQUE INDEX ON list_view_filters (view_id, position) WHERE archived_at IS NULL;

SELECT audit_attach('lists');
SELECT audit_attach('list_views');
SELECT audit_attach('list_view_filters');

-- What a group or role is for, in Markdown (checklists, Mermaid and SVG welcome). Empty text
-- is the one way to say "nothing written", so the column is never NULL.
ALTER TABLE groups ADD COLUMN description TEXT NOT NULL DEFAULT '';
ALTER TABLE roles  ADD COLUMN description TEXT NOT NULL DEFAULT '';
