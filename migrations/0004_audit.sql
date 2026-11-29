-- Stage 1: the audit log, the no-delete guard and the admin lockout guard.
--
-- Every change to an attached table writes one row to audit_events, from a trigger, so a
-- handler that forgets to log cannot leave a gap. Sign-in events are written by the app.
-- Each write runs in a transaction that first sets app.user_id, app.ip and app.request_id
-- (set_config(..., true)); a change made without app.request_id is refused, so nothing can
-- be written without saying who did it.

CREATE TABLE audit_events (
    pkid          BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    occurred_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    calendar_id   UUID,                  -- set for content changes; scopes calendar auditors.
                                         -- The key to calendars(pkid) is added in stage 4.
    actor_user_id UUID REFERENCES users(pkid),   -- NULL: unknown login name, or the server itself
    action        TEXT NOT NULL CHECK (action ~ '^[a-z_]+\.[a-z_]+$'),  -- 'users.update', 'auth.login'
    object_type   TEXT,                  -- table name
    object_id     UUID,
    changes       JSONB,                 -- {field: [old, new]}; app events: details
    ip_address    INET,
    user_agent    TEXT,
    request_id    UUID,
    prev_hash     BYTEA,                 -- row_hash of the row before; NULL only for the first
    row_hash      BYTEA NOT NULL
);
CREATE INDEX ON audit_events (occurred_at DESC);
CREATE INDEX ON audit_events (calendar_id, occurred_at DESC);
CREATE INDEX ON audit_events (object_type, object_id);
CREATE INDEX ON audit_events (actor_user_id, occurred_at DESC);

-- ===== Tamper evidence =====
-- Each row stores the hash of the row before it, so editing or removing an old row (by a
-- database owner who switched the guards off) breaks the chain, and audit_chain_breaks()
-- shows where. Rows are numbered and chained under one lock held to commit, so the chain
-- follows pkid order even with many writers.
CREATE FUNCTION audit_row_hash(prev BYTEA, e audit_events) RETURNS BYTEA
LANGUAGE sql IMMUTABLE AS $$
    SELECT sha256(coalesce(prev, ''::bytea) || convert_to(concat_ws('|',
        e.pkid, extract(epoch FROM e.occurred_at), e.calendar_id, e.actor_user_id, e.action,
        e.object_type, e.object_id, e.changes::text, host(e.ip_address), e.user_agent,
        e.request_id), 'UTF8'))
$$;

CREATE FUNCTION audit_chain_link() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    PERFORM pg_advisory_xact_lock(hashtext('audit_events'));
    NEW.pkid        := nextval(pg_get_serial_sequence('audit_events', 'pkid'));
    NEW.occurred_at := now();
    SELECT row_hash INTO NEW.prev_hash FROM audit_events ORDER BY pkid DESC LIMIT 1;
    NEW.row_hash    := audit_row_hash(NEW.prev_hash, NEW);
    RETURN NEW;
END $$;
CREATE TRIGGER chain BEFORE INSERT ON audit_events
    FOR EACH ROW EXECUTE FUNCTION audit_chain_link();

-- Rows whose link or hash doesn't match: empty when the log is intact.
CREATE FUNCTION audit_chain_breaks() RETURNS TABLE (pkid BIGINT) LANGUAGE sql STABLE AS $$
    SELECT e.pkid
      FROM (SELECT a.*, lag(a.row_hash) OVER (ORDER BY a.pkid) AS expected_prev
              FROM audit_events a) e
     WHERE e.prev_hash IS DISTINCT FROM e.expected_prev
        OR e.row_hash <> audit_row_hash(e.prev_hash,
               ROW(e.pkid, e.occurred_at, e.calendar_id, e.actor_user_id, e.action, e.object_type,
                   e.object_id, e.changes, e.ip_address, e.user_agent, e.request_id,
                   e.prev_hash, e.row_hash)::audit_events)
     ORDER BY e.pkid
$$;

-- The log is append-only: no update, delete or truncate, whoever asks.
CREATE FUNCTION audit_events_append_only() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'audit_events is append-only' USING ERRCODE = 'insufficient_privilege';
END $$;
CREATE TRIGGER append_only BEFORE UPDATE OR DELETE ON audit_events
    FOR EACH ROW EXECUTE FUNCTION audit_events_append_only();
CREATE TRIGGER append_only_truncate BEFORE TRUNCATE ON audit_events
    FOR EACH STATEMENT EXECUTE FUNCTION audit_events_append_only();

-- ===== Change capture =====
-- One row per changed row. Updates store only the fields that changed; inserts store every
-- field as [null, value]. Secrets are never copied: their values show as 'hidden'. Columns named
-- in the trigger's arguments are left out (bookkeeping the app logs as its own event, such as
-- failed_logins); an update that changes nothing else writes no row.
CREATE FUNCTION audit_row_change() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    old_row  JSONB := CASE WHEN TG_OP <> 'INSERT' THEN to_jsonb(OLD) END;
    new_row  JSONB := CASE WHEN TG_OP <> 'DELETE' THEN to_jsonb(NEW) END;
    row_now  JSONB := coalesce(new_row, old_row);
    secrets  TEXT[] := ARRAY['password_hash', 'totp_secret_enc'];
    diff     JSONB := '{}';
    k        TEXT;
    o        JSONB;
    n        JSONB;
BEGIN
    IF coalesce(current_setting('app.request_id', true), '') = '' THEN
        RAISE EXCEPTION 'no audit context: % was changed outside a request transaction', TG_TABLE_NAME
            USING ERRCODE = 'insufficient_privilege',
                  HINT = 'set app.user_id, app.ip and app.request_id with set_config(..., true) first';
    END IF;

    FOR k IN SELECT jsonb_object_keys(row_now) LOOP
        CONTINUE WHEN k = ANY (TG_ARGV);
        o := coalesce(old_row -> k, 'null');
        n := coalesce(new_row -> k, 'null');
        CONTINUE WHEN o = n;
        IF k = ANY (secrets) THEN
            o := CASE WHEN o = 'null' THEN 'null' ELSE '"hidden"' END;
            n := CASE WHEN n = 'null' THEN 'null' ELSE '"hidden"' END;
        END IF;
        diff := diff || jsonb_build_object(k, jsonb_build_array(o, n));
    END LOOP;

    IF TG_OP = 'UPDATE' AND diff = '{}' THEN
        RETURN NULL;
    END IF;

    INSERT INTO audit_events (calendar_id, actor_user_id, action, object_type, object_id,
                              changes, ip_address, request_id)
    VALUES ((row_now ->> 'calendar_id')::uuid,
            nullif(current_setting('app.user_id', true), '')::uuid,
            TG_TABLE_NAME || '.' || lower(TG_OP),
            TG_TABLE_NAME,
            (row_now ->> 'pkid')::uuid,
            diff,
            nullif(current_setting('app.ip', true), '')::inet,
            current_setting('app.request_id', true)::uuid);
    RETURN NULL;
END $$;

-- ===== No deletes, anywhere =====
-- A trigger refuses DELETE and TRUNCATE even from a login that has the right. Only a database
-- owner deliberately disabling it (for example, for a legal erasure request) can remove a row.
CREATE FUNCTION forbid_delete() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'rows in % cannot be deleted; archive, end-date or deactivate them instead',
        TG_TABLE_NAME USING ERRCODE = 'restrict_violation';
END $$;

-- Every app table is attached once, in the migration that creates it:
--   SELECT audit_attach('videos');                      -- audit + no-delete
--   SELECT audit_attach('users', ARRAY['failed_logins']);  -- leave bookkeeping columns out
CREATE FUNCTION audit_attach(tbl regclass, skip_columns TEXT[] DEFAULT '{}') RETURNS void
LANGUAGE plpgsql AS $$
BEGIN
    EXECUTE format('CREATE TRIGGER audit AFTER INSERT OR UPDATE OR DELETE ON %s
                    FOR EACH ROW EXECUTE FUNCTION audit_row_change(%s)',
                   tbl, (SELECT string_agg(quote_literal(c), ', ') FROM unnest(skip_columns) c));
    EXECUTE format('CREATE TRIGGER no_delete BEFORE DELETE ON %s
                    FOR EACH ROW EXECUTE FUNCTION forbid_delete()', tbl);
    EXECUTE format('CREATE TRIGGER no_truncate BEFORE TRUNCATE ON %s
                    FOR EACH STATEMENT EXECUTE FUNCTION forbid_delete()', tbl);
END $$;

-- employment is computed from started_at / ended_at (or copied from them), so it is left out.
SELECT audit_attach('users', ARRAY['employment', 'failed_logins', 'locked_until', 'last_login_at']);
SELECT audit_attach('time_zones');
SELECT audit_attach('system_roles', ARRAY['employment']);
SELECT audit_attach('groups');
SELECT audit_attach('group_members', ARRAY['employment']);
SELECT audit_attach('screens');
SELECT audit_attach('roles');
SELECT audit_attach('role_permissions');
SELECT audit_attach('company_grants');

-- ===== Never lock the company out =====
-- A rule across rows, which no constraint can express: there must always be an admin who can
-- sign in and who isn't set to leave. That means an admin assignment valid now with no end
-- date, on a user employed now with no end date, who can log in and isn't locked by an admin.
-- (A temporary lockout clears itself, so it doesn't count.) Checked at commit, so the app can
-- hand over to a new admin in one transaction.
CREATE FUNCTION require_an_admin() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NOT EXISTS (
        SELECT 1
          FROM system_roles sr
          JOIN users u ON u.pkid = sr.user_id
         WHERE sr.role = 'admin' AND sr.starts_at <= now() AND sr.ends_at IS NULL
           AND u.started_at <= now() AND u.ended_at IS NULL
           AND u.can_login AND u.locked_at IS NULL
    ) THEN
        RAISE EXCEPTION 'this change would leave no admin who can sign in'
            USING ERRCODE = 'check_violation',
                  HINT = 'make someone else an admin first, in the same transaction';
    END IF;
    RETURN NULL;
END $$;
CREATE CONSTRAINT TRIGGER keep_an_admin
    AFTER UPDATE OF started_at, ended_at, can_login, locked_at ON users
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION require_an_admin();
CREATE CONSTRAINT TRIGGER keep_an_admin
    AFTER UPDATE OF user_id, role, starts_at, ends_at ON system_roles
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION require_an_admin();
