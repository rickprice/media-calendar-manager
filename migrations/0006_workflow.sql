-- Stage 3: the workflow crate (crates/workflow). See docs/data-model.md, "Workflow states" and
-- "The workflow crate".
--
-- Everything down to "The app's workflows" belongs to the crate. It knows nothing about videos
-- or gear: it knows kinds, states, versions, steps and subtypes, and every tracked table starts
-- from the same base columns and keys (see workflow_attach). The SQL sits in the app's
-- migrations folder so there is one migration history; the crate's tests run against it.
--
-- Lookup tables hold a stable code the app refers to, the label people see, an order and
-- is_active. An inactive value stays valid on rows that use it but is not offered for new ones.
--
-- Nothing here is ever deleted. A draft version is edited in place; taking a stage, step or
-- subtype out of a draft copies the draft without it and discards the old copy (archived_at
-- on a draft), so the rows a version is made of only ever grow and the audit log keeps it all.

-- ===== Workflow crate: lookups =====

-- The kinds of thing that follow a workflow. Rows and workflows point at the code, not the pkid,
-- so a tracked table can fix its kind with a plain CHECK (workflow_kind = 'video').
CREATE TABLE workflow_kinds (
    pkid       UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    code       TEXT NOT NULL UNIQUE CHECK (code ~ '^[a-z][a-z0-9_]{0,62}$'),
    label      TEXT NOT NULL CHECK (btrim(label) <> ''),
    sort_order INT  NOT NULL,
    is_active  BOOLEAN NOT NULL DEFAULT TRUE
);

-- One shared set of states, reused by every kind; each workflow version picks the ones it uses.
CREATE TABLE workflow_states (
    pkid       UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    code       TEXT NOT NULL UNIQUE CHECK (code ~ '^[a-z][a-z0-9_]{0,62}$'),
    label      TEXT NOT NULL CHECK (btrim(label) <> ''),
    sort_order INT  NOT NULL,
    is_active  BOOLEAN NOT NULL DEFAULT TRUE
);

-- ===== Workflow crate: versions, stages and steps =====

-- Each row is one version of one named workflow for one kind ('Standard' v2 for videos). A draft
-- (published_at NULL) can be edited; publishing freezes it for good, and a change means a new
-- version. Items keep the version they use. archived_at on a published version: no longer
-- offered for new items, which already on it keep it. archived_at on a draft: discarded.
CREATE TABLE workflows (
    pkid         UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    kind         TEXT NOT NULL REFERENCES workflow_kinds(code),
    name         TEXT NOT NULL CHECK (btrim(name) <> '' AND length(name) <= 100),
    version      INT  NOT NULL CHECK (version > 0),
    description  TEXT NOT NULL DEFAULT '',     -- Markdown
    published_at TIMESTAMPTZ,                  -- NULL = draft; set = frozen and offered
    is_default   BOOLEAN NOT NULL DEFAULT FALSE,   -- offered first for its kind
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    archived_at  TIMESTAMPTZ,
    UNIQUE (pkid, kind),                       -- lets a video insist on a video workflow
    CONSTRAINT workflows_default_is_published CHECK (NOT is_default OR published_at IS NOT NULL),
    CONSTRAINT workflows_default_not_archived CHECK (NOT is_default OR archived_at IS NULL)
);
-- One live row per name and version. Discarded drafts step aside so their version can be reused.
CREATE UNIQUE INDEX workflows_version_unique ON workflows (kind, lower(name), version)
    WHERE published_at IS NOT NULL OR archived_at IS NULL;
-- One default per kind.
CREATE UNIQUE INDEX workflows_one_default ON workflows (kind) WHERE is_default;

-- The states one version uses, in what order, under what name, and by when.
CREATE TABLE workflow_state_usage (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    workflow_id UUID NOT NULL REFERENCES workflows(pkid),
    state_id    UUID NOT NULL REFERENCES workflow_states(pkid),
    label       TEXT CHECK (btrim(label) <> ''),  -- NULL = the state's own label ('Skipped')
    sort_order  INT  NOT NULL,
    is_initial  BOOLEAN NOT NULL DEFAULT FALSE,   -- where a new item starts
    due_before  INTERVAL,                 -- T-minus: leave this state this long before the item is
                                          -- due (a video's finish, a shoot need's time); negative =
                                          -- after it (return a rental a day later); NULL = none
    UNIQUE (workflow_id, state_id),       -- target for the items' and steps' foreign keys
    CONSTRAINT workflow_state_usage_order_unique UNIQUE (workflow_id, sort_order)
);
CREATE UNIQUE INDEX workflow_state_usage_one_start ON workflow_state_usage (workflow_id)
    WHERE is_initial;

-- One allowed step in one version. Both ends must be stages of that version (composite keys);
-- a step back, such as Review to Post-production, is just another row.
CREATE TABLE workflow_transitions (
    pkid          UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    workflow_id   UUID NOT NULL REFERENCES workflows(pkid),
    from_state_id UUID NOT NULL,
    to_state_id   UUID NOT NULL,
    label         TEXT CHECK (btrim(label) <> ''),  -- button text, e.g. 'Send back to edit'
    sort_order    INT  NOT NULL,
    CONSTRAINT workflow_transitions_not_to_itself CHECK (from_state_id <> to_state_id),
    CONSTRAINT workflow_transitions_unique UNIQUE (workflow_id, from_state_id, to_state_id),
    FOREIGN KEY (workflow_id, from_state_id) REFERENCES workflow_state_usage (workflow_id, state_id),
    FOREIGN KEY (workflow_id, to_state_id)   REFERENCES workflow_state_usage (workflow_id, state_id)
);

-- ===== Workflow crate: subtypes =====
-- A kind can be split into subtypes (shoot needs: food, rented gear, a permit), and each subtype
-- is offered only the workflows tagged for it. A tracked table whose kind has subtypes adds a
-- workflow_subtype column and one more key, so each row runs only on a version tagged for its
-- subtype; workflow_attach insists on it. No subtype ever gets a table of its own.
CREATE TABLE workflow_subtypes (
    pkid       UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    kind       TEXT NOT NULL REFERENCES workflow_kinds(code),
    code       TEXT NOT NULL CHECK (code ~ '^[a-z][a-z0-9_]{0,62}$'),
    label      TEXT NOT NULL CHECK (btrim(label) <> ''),
    sort_order INT  NOT NULL,
    is_active  BOOLEAN NOT NULL DEFAULT TRUE,
    UNIQUE (kind, code)
);

CREATE TABLE workflow_subtype_usage (       -- which subtypes one version serves
    pkid          UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    workflow_id   UUID NOT NULL,
    workflow_kind TEXT NOT NULL,
    subtype       TEXT NOT NULL,
    FOREIGN KEY (workflow_id, workflow_kind) REFERENCES workflows (pkid, kind),
    FOREIGN KEY (workflow_kind, subtype) REFERENCES workflow_subtypes (kind, code),
    CONSTRAINT workflow_subtype_usage_unique UNIQUE (workflow_id, subtype)  -- the items' key
);

-- ===== Workflow crate: published versions are frozen =====
-- No constraint can say "this row may change only while its parent is a draft". A published
-- version keeps its stages, steps, deadlines and subtypes for good; only description,
-- is_default and archived_at may still change. A discarded draft never changes again.
-- Publishing needs a starting stage, since every new item starts there.
CREATE FUNCTION workflow_freeze() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_TABLE_NAME = 'workflows' THEN
        IF OLD.published_at IS NULL AND OLD.archived_at IS NOT NULL THEN
            RAISE EXCEPTION 'that draft was discarded and cannot change'
                USING ERRCODE = 'check_violation';
        END IF;
        IF OLD.published_at IS NOT NULL
           AND (NEW.kind, NEW.name, NEW.version, NEW.published_at, NEW.created_at)
               IS DISTINCT FROM (OLD.kind, OLD.name, OLD.version, OLD.published_at, OLD.created_at) THEN
            RAISE EXCEPTION 'workflow % version % is published; make a new version instead',
                OLD.name, OLD.version USING ERRCODE = 'check_violation';
        END IF;
        IF OLD.published_at IS NULL AND NEW.published_at IS NOT NULL
           AND NOT EXISTS (SELECT 1 FROM workflow_state_usage
                            WHERE workflow_id = NEW.pkid AND is_initial) THEN
            RAISE EXCEPTION 'pick the stage new items start in before publishing'
                USING ERRCODE = 'check_violation';
        END IF;
    ELSIF EXISTS (SELECT 1 FROM workflows
                   WHERE (published_at IS NOT NULL OR archived_at IS NOT NULL)
                     AND (pkid = NEW.workflow_id OR (TG_OP = 'UPDATE' AND pkid = OLD.workflow_id))) THEN
        RAISE EXCEPTION 'that workflow version is published (or discarded); make a new version instead'
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END $$;

CREATE TRIGGER frozen BEFORE UPDATE ON workflows
    FOR EACH ROW EXECUTE FUNCTION workflow_freeze();
CREATE TRIGGER frozen BEFORE INSERT OR UPDATE ON workflow_state_usage
    FOR EACH ROW EXECUTE FUNCTION workflow_freeze();
CREATE TRIGGER frozen BEFORE INSERT OR UPDATE ON workflow_transitions
    FOR EACH ROW EXECUTE FUNCTION workflow_freeze();
CREATE TRIGGER frozen BEFORE INSERT OR UPDATE ON workflow_subtype_usage
    FOR EACH ROW EXECUTE FUNCTION workflow_freeze();

-- ===== Workflow crate: steps follow the table =====
-- A foreign key cannot compare a row's old and new values, so this is a trigger. A new item must
-- use a published, current version and start in its starting stage; a state change must be a
-- step listed in its version; moving an item to another version keeps its state (the composite
-- key already makes sure that state exists there) and needs a published, current version.
CREATE FUNCTION workflow_check_step() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'INSERT' THEN
        IF NOT EXISTS (SELECT 1 FROM workflows w
                         JOIN workflow_state_usage u ON u.workflow_id = w.pkid
                        WHERE w.pkid = NEW.workflow_id AND w.published_at IS NOT NULL
                          AND w.archived_at IS NULL AND u.state_id = NEW.state_id AND u.is_initial) THEN
            RAISE EXCEPTION 'a new row in % must use a published workflow and start in its first stage',
                TG_TABLE_NAME USING ERRCODE = 'check_violation';
        END IF;
    ELSIF NEW.workflow_id IS DISTINCT FROM OLD.workflow_id THEN
        IF NEW.state_id IS DISTINCT FROM OLD.state_id
           OR NOT EXISTS (SELECT 1 FROM workflows WHERE pkid = NEW.workflow_id
                             AND published_at IS NOT NULL AND archived_at IS NULL) THEN
            RAISE EXCEPTION 'a row in % can only move to a published workflow, keeping its stage',
                TG_TABLE_NAME USING ERRCODE = 'check_violation';
        END IF;
    ELSIF NEW.state_id IS DISTINCT FROM OLD.state_id THEN
        IF NOT EXISTS (SELECT 1 FROM workflow_transitions
                        WHERE workflow_id = NEW.workflow_id AND from_state_id = OLD.state_id
                          AND to_state_id = NEW.state_id) THEN
            RAISE EXCEPTION 'that row in % cannot move from its current stage to the one asked for',
                TG_TABLE_NAME USING ERRCODE = 'check_violation';
        END IF;
    END IF;
    RETURN NEW;
END $$;

-- Putting a table under workflow control. Each kind keeps its own table with its own columns,
-- but every one starts from the same base:
--     pkid          UUID PRIMARY KEY DEFAULT gen_random_uuid(),
--     workflow_id   UUID NOT NULL REFERENCES workflows(pkid),
--     workflow_kind TEXT NOT NULL DEFAULT '<kind>' CHECK (workflow_kind = '<kind>'),
--     state_id      UUID NOT NULL REFERENCES workflow_states(pkid),
--     archived_at   TIMESTAMPTZ,
--     FOREIGN KEY (workflow_id, workflow_kind) REFERENCES workflows (pkid, kind),
--     FOREIGN KEY (workflow_id, state_id) REFERENCES workflow_state_usage (workflow_id, state_id)
-- A kind with subtypes also needs workflow_subtype TEXT NOT NULL and
--     FOREIGN KEY (workflow_id, workflow_subtype) REFERENCES workflow_subtype_usage (workflow_id, subtype)
-- workflow_attach refuses a table that lacks any of it, then adds the step trigger, so no tracked
-- table can drift from the base or skip the checks. Audit is attached separately (audit_attach).
CREATE FUNCTION workflow_attach(tbl regclass, kind TEXT) RETURNS void LANGUAGE plpgsql AS $$
DECLARE defs TEXT[];
BEGIN
    SELECT array_agg(pg_get_constraintdef(oid)) INTO defs FROM pg_constraint WHERE conrelid = tbl;
    IF NOT EXISTS (SELECT 1 FROM workflow_kinds WHERE code = kind) THEN
        RAISE EXCEPTION 'there is no workflow kind %', kind;
    END IF;
    IF (SELECT count(*) FROM pg_attribute
         WHERE attrelid = tbl AND NOT attisdropped
           AND (attname::text, atttypid, attnotnull) IN (('pkid', 'uuid'::regtype, TRUE),
                                                         ('workflow_id', 'uuid'::regtype, TRUE),
                                                         ('workflow_kind', 'text'::regtype, TRUE),
                                                         ('state_id', 'uuid'::regtype, TRUE),
                                                         ('archived_at', 'timestamptz'::regtype, FALSE))) <> 5
       OR NOT 'PRIMARY KEY (pkid)' = ANY (defs)
       OR NOT format('CHECK ((workflow_kind = %L::text))', kind) = ANY (defs)
       OR NOT 'FOREIGN KEY (workflow_id, workflow_kind) REFERENCES workflows(pkid, kind)' = ANY (defs)
       OR NOT 'FOREIGN KEY (workflow_id, state_id) REFERENCES workflow_state_usage(workflow_id, state_id)'
              = ANY (defs) THEN
        RAISE EXCEPTION '% lacks the base workflow columns and keys for kind %', tbl, kind;
    END IF;
    IF EXISTS (SELECT 1 FROM workflow_subtypes s WHERE s.kind = workflow_attach.kind)
       AND (NOT EXISTS (SELECT 1 FROM pg_attribute WHERE attrelid = tbl AND attname = 'workflow_subtype'
                           AND atttypid = 'text'::regtype AND attnotnull AND NOT attisdropped)
            OR NOT 'FOREIGN KEY (workflow_id, workflow_subtype) REFERENCES workflow_subtype_usage(workflow_id, subtype)'
                   = ANY (defs)) THEN
        RAISE EXCEPTION '% lacks workflow_subtype and its key; kind % has subtypes', tbl, kind;
    END IF;
    EXECUTE format('CREATE TRIGGER workflow_step BEFORE INSERT OR UPDATE OF workflow_id, state_id ON %s
                    FOR EACH ROW EXECUTE FUNCTION workflow_check_step()', tbl);
END $$;

SELECT audit_attach('workflow_kinds');
SELECT audit_attach('workflow_states');
SELECT audit_attach('workflows');
SELECT audit_attach('workflow_state_usage');
SELECT audit_attach('workflow_transitions');
SELECT audit_attach('workflow_subtypes');
SELECT audit_attach('workflow_subtype_usage');

-- ===== The app's workflows =====
-- Seeded by the app, not the crate: its kinds, the shared states, and version 1 of each kind's
-- workflows, so the Workflows screen has something to copy from. Their tables (videos, gear,
-- shoot needs) come in later stages and attach with one line each, such as
-- SELECT workflow_attach('videos', 'video'). Migrations run with no signed-in user, so the audit
-- log records these as the server's.
SELECT set_config('app.request_id', gen_random_uuid()::text, true);

INSERT INTO workflow_kinds (code, label, sort_order) VALUES
    ('video', 'Video', 10), ('segment', 'Segment', 20), ('asset', 'Asset', 30),
    ('publication', 'Publication', 40), ('equipment', 'Gear', 50), ('shoot_need', 'Shoot need', 60);

INSERT INTO workflow_states (code, label, sort_order) VALUES
    ('pitch', 'Pitch', 10),               ('planned', 'Planned', 20),
    ('pre_production', 'Pre-production', 30), ('production', 'Production', 40),
    ('post_production', 'Post-production', 50), ('in_progress', 'In progress', 60),
    ('in_review', 'In review', 70),       ('ready', 'Ready', 80),
    ('approved', 'Approved', 90),         ('scheduled', 'Scheduled', 100),
    ('published', 'Published', 110),      ('not_needed', 'Not needed', 120),
    ('removed', 'Removed', 130),
    ('in_use', 'Out on a job', 140),      ('needs_cleaning', 'Needs cleaning', 150),
    ('needs_restock', 'Needs restocking', 160), ('damaged', 'Damaged', 170),
    ('in_repair', 'Out for repair', 180), ('missing', 'Missing', 190),
    ('arranged', 'Arranged', 200),        ('returned', 'Returned', 210);

-- Version 1 of a 'Standard' workflow for each kind, and a 'Short' one for videos with tighter
-- deadlines. Created as drafts, filled in, then published.
INSERT INTO workflows (kind, name, version) VALUES
    ('video', 'Standard', 1), ('video', 'Short', 1), ('segment', 'Standard', 1),
    ('asset', 'Standard', 1), ('publication', 'Standard', 1), ('equipment', 'Standard', 1),
    ('shoot_need', 'Standard', 1), ('shoot_need', 'Food', 1),
    ('shoot_need', 'Rental', 1), ('shoot_need', 'Permit', 1);

INSERT INTO workflow_state_usage (workflow_id, state_id, label, sort_order, is_initial)
SELECT w.pkid, s.pkid, u.label, u.sort_order, u.is_initial
  FROM (VALUES
    ('pitch',           'video',       NULL,        10, TRUE),
    ('pre_production',  'video',       NULL,        20, FALSE),
    ('production',      'video',       NULL,        30, FALSE),
    ('post_production', 'video',       NULL,        40, FALSE),
    ('in_review',       'video',       'Review',    50, FALSE),
    ('ready',           'video',       NULL,        60, FALSE),
    ('published',       'video',       NULL,        70, FALSE),
    ('not_needed',      'video',       'Dropped',   80, FALSE),
    ('planned',         'segment',     NULL,        10, TRUE),
    ('pre_production',  'segment',     'Scripted',  20, FALSE),
    ('production',      'segment',     'Recorded',  30, FALSE),
    ('post_production', 'segment',     'Edited',    40, FALSE),
    ('approved',        'segment',     'Final',     50, FALSE),
    ('not_needed',      'segment',     'Cut',       60, FALSE),
    ('planned',         'asset',       'Needed',    10, TRUE),
    ('in_progress',     'asset',       NULL,        20, FALSE),
    ('ready',           'asset',       NULL,        30, FALSE),
    ('approved',        'asset',       NULL,        40, FALSE),
    ('not_needed',      'asset',       NULL,        50, FALSE),
    ('planned',         'publication', 'Draft',     10, TRUE),
    ('scheduled',       'publication', NULL,        20, FALSE),
    ('published',       'publication', 'Live',      30, FALSE),
    ('not_needed',      'publication', 'Skipped',   40, FALSE),
    ('removed',         'publication', NULL,        50, FALSE),
    ('ready',           'equipment',   NULL,        10, TRUE),
    ('in_use',          'equipment',   NULL,        20, FALSE),
    ('needs_cleaning',  'equipment',   NULL,        30, FALSE),
    ('needs_restock',   'equipment',   NULL,        40, FALSE),
    ('damaged',         'equipment',   NULL,        50, FALSE),
    ('in_repair',       'equipment',   NULL,        60, FALSE),
    ('missing',         'equipment',   NULL,        70, FALSE)
  ) AS u(code, kind, label, sort_order, is_initial)
  JOIN workflow_states s ON s.code = u.code
  JOIN workflows w ON w.kind = u.kind AND w.name = 'Standard';

-- First guess at the allowed steps; people change them by publishing a new version.
INSERT INTO workflow_transitions (workflow_id, from_state_id, to_state_id, label, sort_order)
SELECT w.pkid, f.pkid, d.pkid, t.label, t.sort_order
  FROM (VALUES
    ('video', 'pitch', 'pre_production', 'Green-light', 10),
    ('video', 'pitch', 'not_needed', 'Drop', 20),
    ('video', 'pre_production', 'production', NULL, 30),
    ('video', 'pre_production', 'not_needed', 'Drop', 40),
    ('video', 'production', 'post_production', NULL, 50),
    ('video', 'post_production', 'in_review', 'Send for review', 60),
    ('video', 'in_review', 'post_production', 'Send back to edit', 70),
    ('video', 'in_review', 'ready', 'Approve', 80),
    ('video', 'ready', 'published', NULL, 90),
    ('segment', 'planned', 'pre_production', NULL, 10),
    ('segment', 'pre_production', 'production', NULL, 20),
    ('segment', 'production', 'post_production', NULL, 30),
    ('segment', 'post_production', 'approved', NULL, 40),
    ('segment', 'approved', 'post_production', 'Re-edit', 50),
    ('segment', 'planned', 'not_needed', 'Cut', 60),
    ('segment', 'pre_production', 'not_needed', 'Cut', 70),
    ('segment', 'production', 'not_needed', 'Cut', 80),
    ('segment', 'post_production', 'not_needed', 'Cut', 90),
    ('asset', 'planned', 'in_progress', NULL, 10),
    ('asset', 'planned', 'ready', 'Already have it', 20),
    ('asset', 'in_progress', 'ready', NULL, 30),
    ('asset', 'ready', 'approved', 'Approve', 40),
    ('asset', 'ready', 'in_progress', 'Needs changes', 50),
    ('asset', 'planned', 'not_needed', NULL, 60),
    ('asset', 'in_progress', 'not_needed', NULL, 70),
    ('publication', 'planned', 'scheduled', 'Uploaded', 10),
    ('publication', 'scheduled', 'planned', 'Unschedule', 20),
    ('publication', 'scheduled', 'published', 'Went live', 30),
    ('publication', 'published', 'removed', 'Taken down', 40),
    ('publication', 'planned', 'not_needed', 'Skip', 50),
    ('publication', 'not_needed', 'planned', 'Un-skip', 60),
    ('equipment', 'ready', 'in_use', 'Check out', 10),
    ('equipment', 'in_use', 'ready', 'Back, all good', 20),
    ('equipment', 'in_use', 'needs_cleaning', 'Back, needs cleaning', 30),
    ('equipment', 'in_use', 'needs_restock', 'Back, needs restocking', 40),
    ('equipment', 'needs_cleaning', 'needs_restock', 'Cleaned', 50),
    ('equipment', 'needs_cleaning', 'ready', 'Cleaned, ready', 60),
    ('equipment', 'needs_restock', 'ready', 'Restocked', 70),
    ('equipment', 'ready', 'damaged', 'Report damage', 80),
    ('equipment', 'in_use', 'damaged', 'Report damage', 90),
    ('equipment', 'needs_cleaning', 'damaged', 'Report damage', 100),
    ('equipment', 'needs_restock', 'damaged', 'Report damage', 110),
    ('equipment', 'damaged', 'in_repair', 'Send for repair', 120),
    ('equipment', 'damaged', 'ready', 'Fine after all', 130),
    ('equipment', 'in_repair', 'ready', 'Back from repair', 140),
    ('equipment', 'in_use', 'missing', 'Not returned', 150),
    ('equipment', 'missing', 'ready', 'Found', 160),
    ('equipment', 'missing', 'damaged', 'Found damaged', 170)
  ) AS t(kind, from_code, to_code, label, sort_order)
  JOIN workflow_states f ON f.code = t.from_code
  JOIN workflow_states d ON d.code = t.to_code
  JOIN workflows w ON w.kind = t.kind AND w.name = 'Standard';

-- 'Short' starts as a copy of the standard video workflow.
INSERT INTO workflow_state_usage (workflow_id, state_id, label, sort_order, is_initial)
SELECT sh.pkid, u.state_id, u.label, u.sort_order, u.is_initial
  FROM workflow_state_usage u
  JOIN workflows st ON st.pkid = u.workflow_id AND st.kind = 'video' AND st.name = 'Standard'
  JOIN workflows sh ON sh.kind = 'video' AND sh.name = 'Short';
INSERT INTO workflow_transitions (workflow_id, from_state_id, to_state_id, label, sort_order)
SELECT sh.pkid, t.from_state_id, t.to_state_id, t.label, t.sort_order
  FROM workflow_transitions t
  JOIN workflows st ON st.pkid = t.workflow_id AND st.kind = 'video' AND st.name = 'Standard'
  JOIN workflows sh ON sh.kind = 'video' AND sh.name = 'Short';

-- First guess at each video stage's deadline, counted back from the finish (all guesses).
UPDATE workflow_state_usage u SET due_before = d.before::interval
  FROM (VALUES ('Standard', 'pitch', '28 days'), ('Standard', 'pre_production', '14 days'),
               ('Standard', 'production', '7 days'), ('Standard', 'post_production', '3 days'),
               ('Standard', 'in_review', '1 day'), ('Standard', 'ready', '0'),
               ('Short', 'pitch', '7 days'), ('Short', 'pre_production', '4 days'),
               ('Short', 'production', '3 days'), ('Short', 'post_production', '1 day'),
               ('Short', 'in_review', '12 hours'), ('Short', 'ready', '0')
       ) AS d(workflow, code, before)
  JOIN workflow_states s ON s.code = d.code
  JOIN workflows w ON w.kind = 'video' AND w.name = d.workflow
 WHERE u.state_id = s.pkid AND u.workflow_id = w.pkid;

-- Shoot needs: Standard for most things (a location, a guest), plus Food, Rental and Permit.
-- Deadlines count back from when the need is due (the shoot's start plus its offset).
INSERT INTO workflow_state_usage (workflow_id, state_id, label, sort_order, is_initial, due_before)
SELECT w.pkid, s.pkid, u.label, u.sort_order, u.is_initial, u.before::interval
  FROM (VALUES
    ('Standard', 'planned',    'Needed',         10, TRUE,  '3 days'),
    ('Standard', 'arranged',   'Requested',      20, FALSE, '1 day'),
    ('Standard', 'ready',      'Confirmed',      30, FALSE, NULL),
    ('Standard', 'not_needed', 'Cancelled',      40, FALSE, NULL),
    ('Food',     'planned',    'Needed',         10, TRUE,  '2 days'),
    ('Food',     'arranged',   'Ordered or shopping', 20, FALSE, '30 minutes'),
    ('Food',     'ready',      'Ready',          30, FALSE, NULL),
    ('Food',     'not_needed', 'Cancelled',      40, FALSE, NULL),
    ('Rental',   'planned',    'Needed',         10, TRUE,  '7 days'),
    ('Rental',   'arranged',   'Booked',         20, FALSE, '1 day'),
    ('Rental',   'in_use',     'Picked up',      30, FALSE, '-1 day'),
    ('Rental',   'returned',   'Returned',       40, FALSE, NULL),
    ('Rental',   'not_needed', 'Cancelled',      50, FALSE, NULL),
    ('Permit',   'planned',    'Needed',         10, TRUE,  '21 days'),
    ('Permit',   'arranged',   'Applied',        20, FALSE, '7 days'),
    ('Permit',   'approved',   'Approved',       30, FALSE, '1 day'),
    ('Permit',   'ready',      'In hand',        40, FALSE, NULL),
    ('Permit',   'not_needed', 'Cancelled',      50, FALSE, NULL)
  ) AS u(workflow, code, label, sort_order, is_initial, before)
  JOIN workflow_states s ON s.code = u.code
  JOIN workflows w ON w.kind = 'shoot_need' AND w.name = u.workflow;
INSERT INTO workflow_transitions (workflow_id, from_state_id, to_state_id, label, sort_order)
SELECT w.pkid, f.pkid, d.pkid, t.label, t.sort_order
  FROM (VALUES
    ('Standard', 'planned', 'arranged', 'Requested', 10), ('Standard', 'arranged', 'ready', 'Confirmed', 20),
    ('Standard', 'planned', 'ready', 'Confirmed', 30),    ('Standard', 'planned', 'not_needed', 'Cancel', 40),
    ('Standard', 'arranged', 'not_needed', 'Cancel', 50),
    ('Food', 'planned', 'arranged', 'Ordered or shopping', 10), ('Food', 'arranged', 'ready', 'Ready', 20),
    ('Food', 'planned', 'not_needed', 'Cancel', 30),      ('Food', 'arranged', 'not_needed', 'Cancel', 40),
    ('Rental', 'planned', 'arranged', 'Booked', 10),      ('Rental', 'arranged', 'in_use', 'Picked up', 20),
    ('Rental', 'in_use', 'returned', 'Returned', 30),     ('Rental', 'planned', 'not_needed', 'Cancel', 40),
    ('Rental', 'arranged', 'not_needed', 'Cancel', 50),
    ('Permit', 'planned', 'arranged', 'Applied', 10),     ('Permit', 'arranged', 'approved', 'Approved', 20),
    ('Permit', 'approved', 'ready', 'In hand', 30),       ('Permit', 'planned', 'not_needed', 'Cancel', 40),
    ('Permit', 'arranged', 'not_needed', 'Refused or withdrawn', 50),
    ('Permit', 'approved', 'not_needed', 'Cancel', 60)
  ) AS t(workflow, from_code, to_code, label, sort_order)
  JOIN workflow_states f ON f.code = t.from_code
  JOIN workflow_states d ON d.code = t.to_code
  JOIN workflows w ON w.kind = 'shoot_need' AND w.name = t.workflow;

-- The need types are subtypes of 'shoot_need', and each workflow is tagged with the types it serves.
INSERT INTO workflow_subtypes (kind, code, label, sort_order) VALUES
    ('shoot_need', 'food', 'Food', 10),          ('shoot_need', 'rental', 'Rented gear', 20),
    ('shoot_need', 'location', 'Location', 30),  ('shoot_need', 'permit', 'Permit', 40),
    ('shoot_need', 'transport', 'Transport and parking', 70),
    ('shoot_need', 'hmu', 'Hair, makeup and wardrobe', 80),
    ('shoot_need', 'props', 'Props and set dressing', 90),
    ('shoot_need', 'call_sheet', 'Call sheet', 100), ('shoot_need', 'other', 'Other', 900);
INSERT INTO workflow_subtype_usage (workflow_id, workflow_kind, subtype)
SELECT w.pkid, w.kind, t.subtype
  FROM (VALUES ('Food', 'food'), ('Rental', 'rental'), ('Permit', 'permit'),
               ('Standard', 'location'),
               ('Standard', 'transport'), ('Standard', 'hmu'), ('Standard', 'props'),
               ('Standard', 'call_sheet'), ('Standard', 'other')) AS t(workflow, subtype)
  JOIN workflows w ON w.kind = 'shoot_need' AND w.name = t.workflow;

-- Publish them all; Standard is each kind's default.
UPDATE workflows SET published_at = now();
UPDATE workflows SET is_default = TRUE WHERE name = 'Standard';

-- The Workflows screen's lists.
INSERT INTO lists (code, label) VALUES
    ('workflows', 'Workflows'),
    ('workflow_states', 'Workflow states');
