//! `media-calendar-manager bootstrap-admin`: gives the first admin a one-time password.
//!
//! The migrations create the `admin` user with no password, so nobody can sign in until this
//! runs on the server. It works once: after the admin has a password it refuses.

use password_auth::generate_hash;
use serde_json::json;
use sqlx::PgPool;

use crate::{
    audit::{self, Event, RequestMeta},
    password,
};

#[derive(Debug, thiserror::Error)]
pub enum BootstrapError {
    #[error("the first admin already has a password; ask an admin to reset it instead")]
    AlreadyDone,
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
