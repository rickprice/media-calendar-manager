//! Commands run on the server itself, for when nobody can sign in.
//!
//! `media-calendar-manager bootstrap-admin` gives the first admin a one-time password.
//! The migrations create the `admin` user with no password, so nobody can sign in until this
//! runs on the server. It works once: after the admin has a password it refuses.
//!
//! `media-calendar-manager reset-two-factor LOGIN` is for an admin who lost their phone and has
//! no other admin to reset it on their user page.

use password_auth::generate_hash;
use serde_json::json;
use sqlx::PgPool;

use crate::{
    audit::{self, Event, RequestMeta},
    auth::normalize_login_name,
    password, two_factor,
};

#[derive(Debug, thiserror::Error)]
pub enum BootstrapError {
    #[error("the first admin already has a password; ask an admin to reset it instead")]
    AlreadyDone,
    #[error("nobody with that login name has two-factor sign-in set up")]
    NoTwoFactor,
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
}

/// Sets a random one-time password on the first admin and returns it, to be shown once.
/// The admin must change it at first sign-in.
pub async fn bootstrap_admin(pool: &PgPool) -> Result<String, BootstrapError> {
    let temporary = password::temporary();
    let meta = RequestMeta::server("bootstrap-admin");
    let mut tx = audit::begin(pool, None, &meta).await?;

    let admin = sqlx::query_scalar!(
        "UPDATE users u
            SET password_hash = $1, must_change_password = TRUE, password_changed_at = now()
          WHERE u.login_name = 'admin' AND u.password_hash IS NULL AND u.employment @> now()
            AND EXISTS (SELECT 1 FROM system_roles sr
                         WHERE sr.user_id = u.pkid AND sr.role = 'admin'
                           AND tstzrange(sr.starts_at, sr.ends_at, '[)') @> now())
        RETURNING u.pkid",
        generate_hash(&temporary)
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(BootstrapError::AlreadyDone)?;

    audit::record(
        &mut tx,
        &meta,
        Event {
            action: "auth.bootstrap_admin",
            actor: None,
            user: Some(admin),
            details: json!({ "login_name": "admin" }),
        },
    )
    .await?;
    tx.commit().await?;
    Ok(temporary)
}

/// Turns two-factor off for the user signing in as `login_name` now.
pub async fn reset_two_factor(pool: &PgPool, login_name: &str) -> Result<(), BootstrapError> {
    let login_name = normalize_login_name(login_name);
    let meta = RequestMeta::server("reset-two-factor");
    let mut tx = audit::begin(pool, None, &meta).await?;
    let user = sqlx::query_scalar!(
        "SELECT pkid FROM users WHERE login_name = $1 AND employment @> now()",
        login_name
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(BootstrapError::NoTwoFactor)?;
    if !two_factor::clear(&mut tx, user).await? {
        return Err(BootstrapError::NoTwoFactor);
    }
    audit::record(
        &mut tx,
        &meta,
        Event {
            action: "auth.two_factor_reset",
            actor: None,
            user: Some(user),
            details: json!({ "login_name": login_name }),
        },
    )
    .await?;
    tx.commit().await?;
    Ok(())
}
