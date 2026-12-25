-- Two-factor sign-in (docs/data-model.md, "Accounts and sign-in") and the sign-in limit by IP
-- address. 0002 made totp_secret_enc and totp_confirmed_at; nothing has used them until now.

-- A code works once. This is the 30-second step of the last code accepted: that code and any
-- older one is refused from then on.
ALTER TABLE users
    ADD COLUMN totp_last_step BIGINT,
    ADD CONSTRAINT users_totp_on_has_last_step
        CHECK ((totp_confirmed_at IS NULL) = (totp_last_step IS NULL)),
    -- Like the password: someone who can't sign in has nothing to sign in with.
    ADD CONSTRAINT users_no_totp_unless_login CHECK (can_login OR totp_secret_enc IS NULL);

-- The step moves at every sign-in, which is logged as auth.login: bookkeeping, like last_login_at.
DROP TRIGGER audit ON users;
CREATE TRIGGER audit AFTER INSERT OR UPDATE OR DELETE ON users
    FOR EACH ROW EXECUTE FUNCTION audit_row_change(
        'employment', 'failed_logins', 'locked_until', 'last_login_at', 'totp_last_step');

-- The limit counts an address's failed sign-ins in the audit log itself, so there is no second
-- record to keep in step.
CREATE INDEX audit_events_failed_sign_ins ON audit_events (ip_address, occurred_at)
    WHERE action = 'auth.login_failed';
