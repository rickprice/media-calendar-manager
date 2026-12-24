-- Passkeys: signing in with a phone, laptop or security key instead of a password and a code.
-- The device keeps the private key and checks its owner (fingerprint, face or PIN) itself, so a
-- passkey is two factors on its own.
CREATE TABLE passkeys (
    pkid          UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id       UUID NOT NULL REFERENCES users(pkid),
    name          TEXT NOT NULL CHECK (btrim(name) <> '' AND length(name) <= 100),
    credential_id BYTEA NOT NULL UNIQUE,   -- how the browser names it; one passkey, one user
    credential    JSONB NOT NULL,          -- public key and use counter, as webauthn-rs keeps them
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_used_at  TIMESTAMPTZ,
    archived_at   TIMESTAMPTZ              -- removed: it no longer signs anyone in
);
CREATE INDEX ON passkeys (user_id) WHERE archived_at IS NULL;

-- The counter moves at sign-ins, which are logged as auth.login.
SELECT audit_attach('passkeys', ARRAY['credential', 'last_used_at']);
