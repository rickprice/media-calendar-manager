//! The one write helper. Every change a screen makes starts here, so none can skip the CSRF
//! check, the access check or the audit transaction.

use sqlx::{PgPool, Postgres, Transaction};
use tower_sessions::Session;

use crate::{
    access::{Access, Permission, Scope, Screen},
    audit::{self, RequestMeta},
    auth::SignedIn,
    csrf,
    error::AppError,
};

/// What a write needs from the person making it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    /// A current admin assignment: users, groups, roles, grants, shared views.
    Admin,
    /// A permission on a screen, at the place the row lives (taken from the stored row).
    Screen(Screen, Permission, Scope),
    /// The person's own things that only need them to be able to open the list, such as their
    /// personal saved views. The caller works the answer out from `Access` first.
    OwnList { may_open: bool },
}

/// Checks the form's CSRF token, then the access `need`, then opens the audit transaction that
/// names the signed-in user. Refusals are 403 and not logged.
pub async fn begin(
    pool: &PgPool,
    signed_in: &SignedIn,
    session: &Session,
    meta: &RequestMeta,
    csrf_token: &str,
    need: Need,
) -> Result<Transaction<'static, Postgres>, AppError> {
    csrf::verify(session, csrf_token).await?;
    if !allowed(&signed_in.access, need) {
        return Err(AppError::Forbidden);
    }
    Ok(audit::begin(pool, Some(signed_in.user.pkid), meta).await?)
}

/// Whether `access` meets `need`, for pages that only read.
pub fn allowed(access: &Access, need: Need) -> bool {
    match need {
        Need::Admin => access.is_admin(),
        Need::Screen(screen, permission, scope) => access.allows(screen, permission, scope),
        Need::OwnList { may_open } => may_open,
    }
}

/// A database refusal worded for the person, when the error is one of the schema's rules
/// (a constraint, or one of our triggers saying no). Anything else is a real failure: None.
/// `explain` turns a constraint name into words; unknown names get a general message.
pub fn refusal_message(
    err: &sqlx::Error,
    explain: impl Fn(&str) -> Option<&'static str>,
) -> Option<String> {
    let sqlx::Error::Database(db) = err else {
        return None;
    };
    if let Some(name) = db.constraint() {
        return Some(
            explain(name)
                .map(str::to_string)
                .unwrap_or_else(|| format!("That doesn't fit the rules ({name}).")),
        );
    }
    // Our own triggers raise these with messages written for people.
    match db.code().as_deref() {
        Some("23514" | "23P01" | "23505" | "23503" | "23502" | "23001") => {
            Some(db.message().to_string())
        }
        _ => None,
    }
}
