//! Sign-in, sign-out and password change, each written to the audit log.
//!
//! Sign-in succeeds only when the login name belongs to a user employed right now, who is a
//! login account, isn't locked by an admin or in a temporary lockout, has a password, and the
//! password verifies. Every refusal shows the same message and is logged with its real reason.

use std::sync::LazyLock;

use askama::Template;
use axum::{
    extract::{FromRequestParts, State},
    http::request::Parts,
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
    Form, Router,
};
use axum_login::{AuthnBackend, UserId};
use password_auth::{generate_hash, verify_password};
use serde_json::json;
use sqlx::PgPool;
use tower_sessions::Session;
use uuid::Uuid;

use crate::{
    access::Access,
    audit::{self, Event, RequestMeta},
    csrf,
    error::{render, AppError},
    models::{Credentials, CsrfForm, LoginForm, PasswordForm, User},
    password, AppState,
};

pub type AuthSession = axum_login::AuthSession<Backend>;

/// Wrong passwords in a row before sign-in is refused for a while (Q25).
pub const MAX_FAILED_LOGINS: i32 = 5;
/// How long that lockout lasts. It clears itself; an admin can clear it sooner.
pub const LOCKOUT_MINUTES: i32 = 15;

const SIGN_IN_REFUSED: &str = "Login name or password is wrong.";

/// Checked when the login name is unknown, so a wrong name takes as long as a wrong password.
static DUMMY_HASH: LazyLock<String> = LazyLock::new(|| generate_hash("not a real password"));

/// Why a sign-in was refused, as written to the audit log. The person only ever sees
/// [`SIGN_IN_REFUSED`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    UnknownLogin,
    NotEmployedNow,
    NotLoginAccount,
    LockedByAdmin,
    TemporarilyLockedOut,
    NoPasswordSet,
    WrongPassword,
}

impl Refusal {
    pub fn code(self) -> &'static str {
        match self {
            Refusal::UnknownLogin => "unknown_login",
            Refusal::NotEmployedNow => "not_employed_now",
            Refusal::NotLoginAccount => "not_login_account",
            Refusal::LockedByAdmin => "locked_by_admin",
            Refusal::TemporarilyLockedOut => "temporarily_locked_out",
            Refusal::NoPasswordSet => "no_password_set",
            Refusal::WrongPassword => "wrong_password",
        }
    }
}

/// The parts of an account that decide a sign-in.
#[derive(Debug, Clone, Copy)]
pub struct AccountState {
    pub can_login: bool,
    pub locked_by_admin: bool,
    pub temporarily_locked_out: bool,
    pub has_password: bool,
}

/// Decides a sign-in for a user employed now. Account rules come before the password, so a
/// locked account is refused even with the right password.
pub fn refusal(account: AccountState, password_ok: bool) -> Option<Refusal> {
    if !account.can_login {
        Some(Refusal::NotLoginAccount)
    } else if account.locked_by_admin {
        Some(Refusal::LockedByAdmin)
    } else if account.temporarily_locked_out {
        Some(Refusal::TemporarilyLockedOut)
    } else if !account.has_password {
        Some(Refusal::NoPasswordSet)
    } else if !password_ok {
        Some(Refusal::WrongPassword)
    } else {
        None
    }
}

/// After a wrong password: the new count of failures in a row, and whether to lock out now.
/// Locking starts the count again, so the next lockout needs another full run of failures.
pub fn after_wrong_password(failed_logins: i32) -> (i32, bool) {
    let failed = failed_logins.saturating_add(1);
    if failed >= MAX_FAILED_LOGINS {
        (0, true)
    } else {
        (failed, false)
    }
}

/// Login names are stored in lower case; people may type them in any case.
pub fn normalize_login_name(typed: &str) -> String {
    typed.trim().to_lowercase()
}

#[derive(Debug, Clone)]
pub struct Backend {
    pool: PgPool,
}

impl Backend {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

impl AuthnBackend for Backend {
    type User = User;
    type Credentials = Credentials;
    type Error = sqlx::Error;

    async fn authenticate(
        &self,
        creds: Self::Credentials,
    ) -> Result<Option<Self::User>, Self::Error> {
        sign_in(&self.pool, &creds).await
    }

    /// Runs on every request with a session. A user who has left, was never a login account or
    /// was locked by an admin comes back as None, which ends the session on the very next click.
    async fn get_user(&self, user_id: &UserId<Self>) -> Result<Option<Self::User>, Self::Error> {
        sqlx::query_as!(
            User,
            r#"SELECT u.pkid, u.login_name, u.display_name, u.password_hash,
                      u.must_change_password, tz.code AS "time_zone"
                 FROM users u
                 JOIN time_zones tz ON tz.pkid = u.time_zone_id
                WHERE u.pkid = $1 AND u.employment @> now() AND u.can_login
                  AND u.locked_at IS NULL"#,
            user_id
        )
        .fetch_optional(&self.pool)
        .await
    }
}

/// Checks a sign-in, keeps the failure count, and logs the outcome, all in one audit
/// transaction. Returns the user on success.
pub async fn sign_in(pool: &PgPool, creds: &Credentials) -> Result<Option<User>, sqlx::Error> {
    let login_name = normalize_login_name(&creds.login_name);
    let meta = &creds.meta;
    let mut tx = audit::begin(pool, None, meta).await?;

    let account = sqlx::query!(
        r#"SELECT pkid, login_name, display_name, password_hash, must_change_password, can_login,
                  failed_logins,
                  (SELECT code FROM time_zones WHERE time_zones.pkid = users.time_zone_id)
                      AS "time_zone!",
                  locked_at IS NOT NULL AS "locked_by_admin!",
                  coalesce(locked_until > now(), false) AS "temporarily_locked_out!"
             FROM users
            WHERE login_name = $1 AND employment @> now()
              FOR UPDATE"#,
        login_name
    )
    .fetch_optional(&mut *tx)
    .await?;

    let Some(account) = account else {
        // Spend the same time as a real check, then say why in the log only.
        let _ = verify_password(&creds.password, &DUMMY_HASH);
        let former = sqlx::query_scalar!(
            "SELECT pkid FROM users WHERE login_name = $1 ORDER BY started_at DESC LIMIT 1",
            login_name
        )
        .fetch_optional(&mut *tx)
        .await?;
        let reason = if former.is_some() {
            Refusal::NotEmployedNow
        } else {
            Refusal::UnknownLogin
        };
        log_refusal(&mut tx, meta, former, &login_name, reason).await?;
        tx.commit().await?;
        return Ok(None);
    };

    let password_ok = verify_password(
        &creds.password,
        account.password_hash.as_deref().unwrap_or(&DUMMY_HASH),
    )
    .is_ok();
    let state = AccountState {
        can_login: account.can_login,
        locked_by_admin: account.locked_by_admin,
        temporarily_locked_out: account.temporarily_locked_out,
        has_password: account.password_hash.is_some(),
    };

    match refusal(state, password_ok) {
        Some(Refusal::WrongPassword) => {
            let (failed, lock) = after_wrong_password(account.failed_logins);
            sqlx::query!(
                "UPDATE users
                    SET failed_logins = $2,
                        locked_until = CASE WHEN $3 THEN now() + make_interval(mins => $4)
                                            ELSE locked_until END
                  WHERE pkid = $1",
                account.pkid,
                failed,
                lock,
                LOCKOUT_MINUTES,
            )
            .execute(&mut *tx)
            .await?;
            log_refusal(
                &mut tx,
                meta,
                Some(account.pkid),
                &login_name,
                Refusal::WrongPassword,
            )
            .await?;
            if lock {
                audit::record(
                    &mut tx,
                    meta,
                    Event {
                        action: "auth.lockout",
                        actor: None,
                        user: Some(account.pkid),
                        details: json!({ "minutes": LOCKOUT_MINUTES, "failed_logins": MAX_FAILED_LOGINS }),
                    },
                )
                .await?;
            }
            tx.commit().await?;
            Ok(None)
        }
        Some(reason) => {
            log_refusal(&mut tx, meta, Some(account.pkid), &login_name, reason).await?;
            tx.commit().await?;
            Ok(None)
        }
        None => {
            sqlx::query!(
                "UPDATE users SET failed_logins = 0, locked_until = NULL, last_login_at = now()
                  WHERE pkid = $1",
                account.pkid
            )
            .execute(&mut *tx)
            .await?;
            audit::record(
                &mut tx,
                meta,
                Event {
                    action: "auth.login",
                    actor: Some(account.pkid),
                    user: Some(account.pkid),
                    details: json!({ "login_name": login_name }),
                },
            )
            .await?;
            tx.commit().await?;
            Ok(Some(User {
                pkid: account.pkid,
                login_name: account.login_name,
                display_name: account.display_name,
                password_hash: account.password_hash,
                must_change_password: account.must_change_password,
                time_zone: account.time_zone,
            }))
        }
    }
}

/// A failed sign-in names the account tried (when there is one) but no actor: who typed the
/// password is not proven.
async fn log_refusal(
    conn: &mut sqlx::PgConnection,
    meta: &RequestMeta,
    user: Option<Uuid>,
    login_name: &str,
    reason: Refusal,
) -> Result<(), sqlx::Error> {
    audit::record(
        conn,
        meta,
        Event {
            action: "auth.login_failed",
            actor: None,
            user,
            details: json!({ "login_name": login_name, "reason": reason.code() }),
        },
    )
    .await
}

/// A signed-in user who may use the app, with their access for this request. Handlers take
/// this instead of `AuthSession`. Not signed in: to the sign-in page. Must change password: to
/// the change-password page, and nowhere else.
pub struct SignedIn {
    pub user: User,
    pub access: Access,
}

impl FromRequestParts<AppState> for SignedIn {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let auth = AuthSession::from_request_parts(parts, state)
            .await
            .map_err(IntoResponse::into_response)?;
        let Some(user) = auth.user().await else {
            return Err(Redirect::to("/login").into_response());
        };
        if user.must_change_password {
            return Err(Redirect::to("/account/password").into_response());
        }
        let mut conn = state
            .pool
            .acquire()
            .await
            .map_err(|err| AppError::from(err).into_response())?;
        let access = Access::load(&mut conn, user.pkid)
            .await
            .map_err(|err| AppError::from(err).into_response())?;
        Ok(Self { user, access })
    }
}

#[derive(Template)]
#[template(path = "login.html")]
struct LoginTemplate {
    error: Option<String>,
    csrf_token: String,
}

#[derive(Template)]
#[template(path = "password.html")]
struct PasswordTemplate {
    error: Option<String>,
    csrf_token: String,
    forced: bool,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/login", get(login_form).post(login))
        .route("/logout", post(logout))
        .route(
            "/account/password",
            get(password_form).post(change_password),
        )
}

async fn login_form(session: Session) -> Result<Response, AppError> {
    render(LoginTemplate {
        error: None,
        csrf_token: csrf::token(&session).await?,
    })
}

async fn login(
    auth_session: AuthSession,
    session: Session,
    meta: RequestMeta,
    Form(form): Form<LoginForm>,
) -> Result<Response, AppError> {
    csrf::verify(&session, &form.csrf_token).await?;

    let creds = Credentials {
        login_name: form.login_name,
        password: form.password,
        meta,
    };
    let Some(user) = auth_session.authenticate(creds).await? else {
        return render(LoginTemplate {
            error: Some(SIGN_IN_REFUSED.to_string()),
            csrf_token: csrf::token(&session).await?,
        });
    };

    auth_session.login(&user).await?; // issues a new session id
    csrf::rotate(&session).await?;

    let next = if user.must_change_password {
        "/account/password"
    } else {
        "/dashboard"
    };
    Ok(Redirect::to(next).into_response())
}

async fn logout(
    State(state): State<AppState>,
    auth_session: AuthSession,
    session: Session,
    meta: RequestMeta,
    Form(form): Form<CsrfForm>,
) -> Result<Response, AppError> {
    csrf::verify(&session, &form.csrf_token).await?;

    if let Some(user) = auth_session.user().await {
        let mut tx = audit::begin(&state.pool, Some(user.pkid), &meta).await?;
        audit::record(
            &mut tx,
            &meta,
            Event {
                action: "auth.logout",
                actor: Some(user.pkid),
                user: Some(user.pkid),
                details: json!({}),
            },
        )
        .await?;
        tx.commit().await?;
    }
    auth_session.logout().await?;
    Ok(Redirect::to("/login").into_response())
}

async fn password_form(auth_session: AuthSession, session: Session) -> Result<Response, AppError> {
    let Some(user) = auth_session.user().await else {
        return Ok(Redirect::to("/login").into_response());
    };
    render(PasswordTemplate {
        error: None,
        csrf_token: csrf::token(&session).await?,
        forced: user.must_change_password,
    })
}

async fn change_password(
    State(state): State<AppState>,
    auth_session: AuthSession,
    session: Session,
    meta: RequestMeta,
    Form(form): Form<PasswordForm>,
) -> Result<Response, AppError> {
    csrf::verify(&session, &form.csrf_token).await?;
    let Some(user) = auth_session.user().await else {
        return Ok(Redirect::to("/login").into_response());
    };

    let problem = if !user
        .password_hash
        .as_deref()
        .is_some_and(|hash| verify_password(&form.current_password, hash).is_ok())
    {
        Some("Your current password is wrong.")
    } else if form.new_password != form.confirm_password {
        Some("The two new passwords don't match.")
    } else {
        password::check(
            &form.new_password,
            &form.current_password,
            &[&user.login_name, &user.display_name],
        )
        .err()
        .map(|problem| problem.message())
    };
    if let Some(problem) = problem {
        return render(PasswordTemplate {
            error: Some(problem.to_string()),
            csrf_token: csrf::token(&session).await?,
            forced: user.must_change_password,
        });
    }

    let hash = generate_hash(&form.new_password);
    let mut tx = audit::begin(&state.pool, Some(user.pkid), &meta).await?;
    sqlx::query!(
        "UPDATE users
            SET password_hash = $2, must_change_password = FALSE, password_changed_at = now()
          WHERE pkid = $1",
        user.pkid,
        hash
    )
    .execute(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &meta,
        Event {
            action: "auth.password_changed",
            actor: Some(user.pkid),
            user: Some(user.pkid),
            details: json!({}),
        },
    )
    .await?;
    tx.commit().await?;

    // The session is tied to the password hash: sign this session in again with the new one.
    // Every other session of this user ends.
    let user = User {
        password_hash: Some(hash),
        must_change_password: false,
        ..user
    };
    auth_session.login(&user).await?;
    Ok(Redirect::to("/dashboard").into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    const OPEN: AccountState = AccountState {
        can_login: true,
        locked_by_admin: false,
        temporarily_locked_out: false,
        has_password: true,
    };

    #[test]
    fn an_open_account_with_the_right_password_signs_in() {
        assert_eq!(refusal(OPEN, true), None);
    }

    #[test]
    fn a_wrong_password_is_refused() {
        assert_eq!(refusal(OPEN, false), Some(Refusal::WrongPassword));
    }

    #[test]
    fn account_rules_win_even_with_the_right_password() {
        let not_login = AccountState {
            can_login: false,
            ..OPEN
        };
        let admin_locked = AccountState {
            locked_by_admin: true,
            ..OPEN
        };
        let locked_out = AccountState {
            temporarily_locked_out: true,
            ..OPEN
        };
        let no_password = AccountState {
            has_password: false,
            ..OPEN
        };
        assert_eq!(refusal(not_login, true), Some(Refusal::NotLoginAccount));
        assert_eq!(refusal(admin_locked, true), Some(Refusal::LockedByAdmin));
        assert_eq!(
            refusal(locked_out, true),
            Some(Refusal::TemporarilyLockedOut)
        );
        assert_eq!(refusal(no_password, true), Some(Refusal::NoPasswordSet));
    }

    #[test]
    fn a_locked_out_account_does_not_count_more_failures() {
        let locked_out = AccountState {
            temporarily_locked_out: true,
            ..OPEN
        };
        assert_eq!(
            refusal(locked_out, false),
            Some(Refusal::TemporarilyLockedOut)
        );
    }

    #[test]
    fn the_fifth_wrong_password_in_a_row_locks_out_and_starts_over() {
        assert_eq!(after_wrong_password(0), (1, false));
        assert_eq!(after_wrong_password(3), (4, false));
        assert_eq!(after_wrong_password(4), (0, true));
    }

    #[test]
    fn login_names_are_matched_in_lower_case_without_spaces() {
        assert_eq!(normalize_login_name("  Sam.Rivera "), "sam.rivera");
    }

    #[test]
    fn refusal_codes_are_distinct() {
        let all = [
            Refusal::UnknownLogin,
            Refusal::NotEmployedNow,
            Refusal::NotLoginAccount,
            Refusal::LockedByAdmin,
            Refusal::TemporarilyLockedOut,
            Refusal::NoPasswordSet,
            Refusal::WrongPassword,
        ];
        let mut codes: Vec<_> = all.iter().map(|r| r.code()).collect();
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), all.len());
    }
}
