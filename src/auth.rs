//! Sign-in, sign-out and password change, each written to the audit log.
//!
//! Sign-in succeeds only when the login name belongs to a user employed right now, who is a
//! login account, isn't locked by an admin or in a temporary lockout, has a password, and the
//! password verifies, followed by a code from the authenticator app when two-factor is on. Every
//! refusal shows the same message and is logged with its real reason. An address with too many
//! failures is refused for a while whatever it types.

use std::{
    net::{IpAddr, Ipv6Addr},
    sync::LazyLock,
};

use askama::Template;
use axum::{
    extract::{FromRequestParts, State},
    http::{request::Parts, StatusCode},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
    Form, Router,
};
use axum_login::{AuthnBackend, UserId};
use chrono::{DateTime, Utc};
use password_auth::{generate_hash, verify_password};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool};
use tower_sessions::Session;
use uuid::Uuid;

use crate::{
    access::Access,
    audit::{self, Event, RequestMeta},
    csrf,
    error::{render, AppError},
    models::{CodeForm, Credentials, CsrfForm, LoginForm, PasswordForm, User},
    password, two_factor, AppState,
};

pub type AuthSession = axum_login::AuthSession<Backend>;

/// Wrong passwords or codes in a row before sign-in is refused for a while (Q25).
pub const MAX_FAILED_LOGINS: i32 = 5;
/// How long that lockout lasts. It clears itself; an admin can clear it sooner.
pub const LOCKOUT_MINUTES: i32 = 15;

const SIGN_IN_REFUSED: &str = "Login name or password is wrong.";
const TOO_MANY_FROM_ADDRESS: &str =
    "Too many failed sign-ins from your network. Wait 15 minutes, then try again.";
const TOO_MANY_CODES: &str = "Too many wrong codes. Wait 15 minutes, then sign in again.";
const CODE_TOO_LATE: &str = "That took too long. Sign in again.";

/// Where the session keeps a [`PasswordAccepted`].
const ACCEPTED: &str = "password_accepted";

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
    WrongCode,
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
            Refusal::WrongCode => "wrong_code",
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

/// After a wrong password or code: the new count of failures in a row, and whether to lock out now.
/// Locking starts the count again, so the next lockout needs another full run of failures.
pub fn after_failure(failed_logins: i32) -> (i32, bool) {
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
        Ok(sign_in(&self.pool, &creds).await?.done())
    }

    /// Runs on every request with a session. A user who has left, was never a login account or
    /// was locked by an admin comes back as None, which ends the session on the very next click.
    async fn get_user(&self, user_id: &UserId<Self>) -> Result<Option<Self::User>, Self::Error> {
        let row = sqlx::query!(
            r#"SELECT u.pkid, u.login_name, u.display_name, u.password_hash,
                      u.must_change_password, tz.code AS "time_zone", u.totp_confirmed_at
                 FROM users u
                 JOIN time_zones tz ON tz.pkid = u.time_zone_id
                WHERE u.pkid = $1 AND u.employment @> now() AND u.can_login
                  AND u.locked_at IS NULL"#,
            user_id
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|row| {
            User::new(
                row.pkid,
                row.login_name,
                row.display_name,
                row.password_hash,
                row.must_change_password,
                row.time_zone,
                row.totp_confirmed_at,
            )
        }))
    }
}

/// Refuses more sign-ins from an address after this many failures there in
/// [`IP_WINDOW_MINUTES`] (guess). Well above the account lockout, since a whole office can share
/// one address.
pub const MAX_FAILED_PER_IP: i64 = 20;
pub const IP_WINDOW_MINUTES: i32 = 15;

/// How long someone has to type their code after their password.
pub const CODE_MINUTES: i64 = 5;

/// What came of a login name and password.
#[derive(Debug)]
pub enum SignIn {
    Done(User),
    /// The password is right, and this account also needs a code.
    NeedsCode(PasswordAccepted),
    Refused,
    /// Too many failures from this address; the account wasn't even looked at.
    TooManyFromAddress,
}

impl SignIn {
    /// The user, when the sign-in is complete.
    pub fn done(self) -> Option<User> {
        match self {
            SignIn::Done(user) => Some(user),
            _ => None,
        }
    }
}

/// What came of a code typed after the password.
#[derive(Debug)]
pub enum CodeSignIn {
    Done(User),
    WrongCode,
    /// The sign-in has to start again from the password; the text says why.
    StartAgain(&'static str),
}

/// Kept in the session between the password and the code. It gives no access by itself.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PasswordAccepted {
    user: Uuid,
    login_name: String,
    /// SHA-256 of the password hash, so a password changed meanwhile ends this sign-in.
    password: Vec<u8>,
    pub at: DateTime<Utc>,
}

fn digest(password_hash: Option<&str>) -> Vec<u8> {
    Sha256::digest(password_hash.unwrap_or_default()).to_vec()
}

/// What sign-in reads of an account.
struct Account {
    pkid: Uuid,
    login_name: String,
    display_name: String,
    password_hash: Option<String>,
    must_change_password: bool,
    can_login: bool,
    failed_logins: i32,
    time_zone: String,
    locked_by_admin: bool,
    temporarily_locked_out: bool,
    totp_secret_enc: Option<Vec<u8>>,
    totp_confirmed_at: Option<DateTime<Utc>>,
    totp_last_step: Option<i64>,
}

impl Account {
    /// The account someone employed now signs in to as `login_name`, locked for this transaction.
    async fn load(conn: &mut PgConnection, login_name: &str) -> Result<Option<Self>, sqlx::Error> {
        sqlx::query_as!(
            Account,
            r#"SELECT pkid, login_name, display_name, password_hash, must_change_password,
                      can_login, failed_logins,
                      (SELECT code FROM time_zones WHERE time_zones.pkid = users.time_zone_id)
                          AS "time_zone!",
                      locked_at IS NOT NULL AS "locked_by_admin!",
                      coalesce(locked_until > now(), false) AS "temporarily_locked_out!",
                      totp_secret_enc, totp_confirmed_at, totp_last_step
                 FROM users
                WHERE login_name = $1 AND employment @> now()
                  FOR UPDATE"#,
            login_name
        )
        .fetch_optional(conn)
        .await
    }

    fn state(&self) -> AccountState {
        AccountState {
            can_login: self.can_login,
            locked_by_admin: self.locked_by_admin,
            temporarily_locked_out: self.temporarily_locked_out,
            has_password: self.password_hash.is_some(),
        }
    }

    fn into_user(self) -> User {
        User::new(
            self.pkid,
            self.login_name,
            self.display_name,
            self.password_hash,
            self.must_change_password,
            self.time_zone,
            self.totp_confirmed_at,
        )
    }
}

/// Checks a login name and password, keeps the failure count, and logs the outcome, all in one
/// audit transaction.
pub async fn sign_in(pool: &PgPool, creds: &Credentials) -> Result<SignIn, sqlx::Error> {
    let login_name = normalize_login_name(&creds.login_name);
    let meta = &creds.meta;
    let mut tx = audit::begin(pool, None, meta).await?;

    // Not logged each time: a flood of attempts would fill the audit log. The block itself is.
    if failures_from_address(&mut tx, meta).await? >= MAX_FAILED_PER_IP {
        return Ok(SignIn::TooManyFromAddress);
    }

    let Some(account) = Account::load(&mut tx, &login_name).await? else {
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
        return Ok(SignIn::Refused);
    };

    let password_ok = verify_password(
        &creds.password,
        account.password_hash.as_deref().unwrap_or(&DUMMY_HASH),
    )
    .is_ok();

    let outcome = match refusal(account.state(), password_ok) {
        Some(Refusal::WrongPassword) => {
            count_failure(&mut tx, meta, &account, Refusal::WrongPassword).await?;
            SignIn::Refused
        }
        Some(reason) => {
            log_refusal(&mut tx, meta, Some(account.pkid), &login_name, reason).await?;
            SignIn::Refused
        }
        None if account.totp_confirmed_at.is_some() => {
            // The failure count stays until the code is right too, or someone with the password
            // could clear it between guesses at the code.
            audit::record(
                &mut tx,
                meta,
                Event {
                    action: "auth.password_accepted",
                    actor: None,
                    user: Some(account.pkid),
                    details: json!({ "login_name": login_name }),
                },
            )
            .await?;
            SignIn::NeedsCode(PasswordAccepted {
                user: account.pkid,
                login_name,
                password: digest(account.password_hash.as_deref()),
                at: Utc::now(),
            })
        }
        None => {
            complete(&mut tx, meta, &account, None).await?;
            SignIn::Done(account.into_user())
        }
    };
    tx.commit().await?;
    Ok(outcome)
}

/// Checks the code of someone whose password was accepted. The account is looked at afresh:
/// anything that would refuse the password now refuses the code. Wrong codes count towards the
/// same lockout as wrong passwords.
pub async fn sign_in_code(
    pool: &PgPool,
    key: &two_factor::Key,
    accepted: &PasswordAccepted,
    code: &str,
    meta: &RequestMeta,
) -> Result<CodeSignIn, AppError> {
    let age = Utc::now() - accepted.at;
    if age > chrono::Duration::minutes(CODE_MINUTES) {
        return Ok(CodeSignIn::StartAgain(CODE_TOO_LATE));
    }
    let mut tx = audit::begin(pool, None, meta).await?;
    if failures_from_address(&mut tx, meta).await? >= MAX_FAILED_PER_IP {
        return Ok(CodeSignIn::StartAgain(TOO_MANY_FROM_ADDRESS));
    }
    let account = Account::load(&mut tx, &accepted.login_name)
        .await?
        .filter(|account| account.pkid == accepted.user);
    let Some(account) = account else {
        return Ok(CodeSignIn::StartAgain(SIGN_IN_REFUSED));
    };
    let same_password = digest(account.password_hash.as_deref()) == accepted.password;
    if let Some(reason) = refusal(account.state(), same_password) {
        log_refusal(
            &mut tx,
            meta,
            Some(account.pkid),
            &accepted.login_name,
            reason,
        )
        .await?;
        tx.commit().await?;
        return Ok(CodeSignIn::StartAgain(SIGN_IN_REFUSED));
    }
    let (Some(sealed), Some(_)) = (&account.totp_secret_enc, account.totp_confirmed_at) else {
        // Two-factor was reset since the password: that sign-in has nothing left to check.
        return Ok(CodeSignIn::StartAgain(CODE_TOO_LATE));
    };
    let secret = key.open(account.pkid, sealed)?;
    let step = two_factor::matching_step(
        &secret,
        code,
        two_factor::step_now(),
        account.totp_last_step,
    );
    let outcome = match step {
        Some(step) => {
            complete(&mut tx, meta, &account, Some(step)).await?;
            CodeSignIn::Done(account.into_user())
        }
        None if count_failure(&mut tx, meta, &account, Refusal::WrongCode).await? => {
            CodeSignIn::StartAgain(TOO_MANY_CODES)
        }
        None => CodeSignIn::WrongCode,
    };
    tx.commit().await?;
    Ok(outcome)
}

/// Clears the failure count, notes the code used, if any, and logs the sign-in.
async fn complete(
    conn: &mut PgConnection,
    meta: &RequestMeta,
    account: &Account,
    step: Option<i64>,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE users
            SET failed_logins = 0, locked_until = NULL, last_login_at = now(),
                totp_last_step = coalesce($2, totp_last_step)
          WHERE pkid = $1",
        account.pkid,
        step
    )
    .execute(&mut *conn)
    .await?;
    audit::record(
        conn,
        meta,
        Event {
            action: "auth.login",
            actor: Some(account.pkid),
            user: Some(account.pkid),
            details: json!({ "login_name": account.login_name, "two_factor": step.is_some() }),
        },
    )
    .await
}

/// Counts and logs a wrong password or code. True when it locked the account out.
async fn count_failure(
    conn: &mut PgConnection,
    meta: &RequestMeta,
    account: &Account,
    reason: Refusal,
) -> Result<bool, sqlx::Error> {
    let (failed, lock) = after_failure(account.failed_logins);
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
    .execute(&mut *conn)
    .await?;
    log_refusal(conn, meta, Some(account.pkid), &account.login_name, reason).await?;
    if lock {
        audit::record(
            conn,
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
    Ok(lock)
}

/// The addresses that count as one: a single IPv4 address, or an IPv6 /64, since one connection
/// is given that many. None on this machine itself: that is a proxy that doesn't say who is
/// asking, and a limit would shut out everyone behind it at once.
fn address_block(ip: IpAddr) -> Option<(IpAddr, IpAddr)> {
    match ip {
        ip if ip.is_loopback() => None,
        IpAddr::V4(_) => Some((ip, ip)),
        IpAddr::V6(v6) => {
            let first = v6.to_bits() & (u128::MAX << 64);
            let last = first | u128::from(u64::MAX);
            Some((
                Ipv6Addr::from_bits(first).into(),
                Ipv6Addr::from_bits(last).into(),
            ))
        }
    }
}

/// Failed sign-ins from the request's address in the last [`IP_WINDOW_MINUTES`], whatever the
/// login name. Attempts made at the same moment don't see each other, so a few more than the
/// limit can slip in: at most one per database connection.
async fn failures_from_address(
    conn: &mut PgConnection,
    meta: &RequestMeta,
) -> Result<i64, sqlx::Error> {
    let Some((first, last)) = meta.ip.and_then(address_block) else {
        return Ok(0);
    };
    sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM audit_events
            WHERE action = 'auth.login_failed'
              AND ip_address BETWEEN $1::text::inet AND $2::text::inet
              AND occurred_at > now() - make_interval(mins => $3)"#,
        first.to_string(),
        last.to_string(),
        IP_WINDOW_MINUTES
    )
    .fetch_one(conn)
    .await
}

/// A failed sign-in names the account tried (when there is one) but no actor: who typed the
/// password is not proven.
async fn log_refusal(
    conn: &mut PgConnection,
    meta: &RequestMeta,
    user: Option<Uuid>,
    login_name: &str,
    reason: Refusal,
) -> Result<(), sqlx::Error> {
    audit::record(
        &mut *conn,
        meta,
        Event {
            action: "auth.login_failed",
            actor: None,
            user,
            details: json!({ "login_name": login_name, "reason": reason.code() }),
        },
    )
    .await?;
    if failures_from_address(conn, meta).await? == MAX_FAILED_PER_IP {
        audit::record(
            conn,
            meta,
            Event {
                action: "auth.address_blocked",
                actor: None,
                user: None,
                details: json!({ "minutes": IP_WINDOW_MINUTES, "failed_logins": MAX_FAILED_PER_IP }),
            },
        )
        .await?;
    }
    Ok(())
}

/// A signed-in user who may use the app, with their access for this request. Handlers take
/// this instead of `AuthSession`. Not signed in: to the sign-in page. Must change password: to
/// the change-password page, and nowhere else. An admin without two-factor: to set it up.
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
        if access.is_admin() && user.two_factor_since.is_none() {
            return Err(Redirect::to(two_factor::PATH).into_response());
        }
        Ok(Self { user, access })
    }
}

#[derive(Template)]
#[template(path = "login.html")]
struct LoginTemplate {
    error: Option<&'static str>,
    csrf_token: String,
}

#[derive(Template)]
#[template(path = "login_code.html")]
struct CodeTemplate {
    error: Option<&'static str>,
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
        .route("/login/code", get(code_form).post(code))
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

/// The sign-in page again, saying why.
async fn login_again(
    session: &Session,
    status: StatusCode,
    error: &'static str,
) -> Result<Response, AppError> {
    let page = render(LoginTemplate {
        error: Some(error),
        csrf_token: csrf::token(session).await?,
    })?;
    Ok((status, page).into_response())
}

async fn login(
    State(state): State<AppState>,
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
    match sign_in(&state.pool, &creds).await? {
        SignIn::Done(user) => enter(&auth_session, &session, user).await,
        SignIn::NeedsCode(accepted) => {
            session.cycle_id().await?;
            session.insert(ACCEPTED, accepted).await?;
            Ok(Redirect::to("/login/code").into_response())
        }
        SignIn::Refused => login_again(&session, StatusCode::OK, SIGN_IN_REFUSED).await,
        SignIn::TooManyFromAddress => {
            let status = StatusCode::TOO_MANY_REQUESTS;
            login_again(&session, status, TOO_MANY_FROM_ADDRESS).await
        }
    }
}

async fn code_form(session: Session) -> Result<Response, AppError> {
    if session.get::<PasswordAccepted>(ACCEPTED).await?.is_none() {
        return Ok(Redirect::to("/login").into_response());
    }
    render(CodeTemplate {
        error: None,
        csrf_token: csrf::token(&session).await?,
    })
}

async fn code(
    State(state): State<AppState>,
    auth_session: AuthSession,
    session: Session,
    meta: RequestMeta,
    Form(form): Form<CodeForm>,
) -> Result<Response, AppError> {
    csrf::verify(&session, &form.csrf_token).await?;
    let Some(accepted) = session.get::<PasswordAccepted>(ACCEPTED).await? else {
        return Ok(Redirect::to("/login").into_response());
    };
    let key = &state.two_factor_key;
    match sign_in_code(&state.pool, key, &accepted, &form.code, &meta).await? {
        CodeSignIn::Done(user) => {
            session.remove::<PasswordAccepted>(ACCEPTED).await?;
            enter(&auth_session, &session, user).await
        }
        CodeSignIn::WrongCode => render(CodeTemplate {
            error: Some(two_factor::WRONG_CODE),
            csrf_token: csrf::token(&session).await?,
        }),
        CodeSignIn::StartAgain(why) => {
            session.remove::<PasswordAccepted>(ACCEPTED).await?;
            login_again(&session, StatusCode::OK, why).await
        }
    }
}

/// Signs this browser in as `user`, whose sign-in is complete.
async fn enter(
    auth_session: &AuthSession,
    session: &Session,
    user: User,
) -> Result<Response, AppError> {
    auth_session.login(&user).await?; // issues a new session id
    csrf::rotate(session).await?;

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
    auth_session.login(&user.with_new_password(hash)).await?;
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
        assert_eq!(after_failure(0), (1, false));
        assert_eq!(after_failure(3), (4, false));
        assert_eq!(after_failure(4), (0, true));
    }

    #[test]
    fn an_ipv6_connection_counts_as_one_address_and_this_machine_as_none() {
        let block = |ip: &str| address_block(ip.parse().unwrap());
        let ip = |ip: &str| ip.parse::<IpAddr>().unwrap();
        assert_eq!(
            block("2001:db8:1:2:3:4:5:6"),
            Some((ip("2001:db8:1:2::"), ip("2001:db8:1:2:ffff:ffff:ffff:ffff")))
        );
        assert_eq!(block("192.0.2.7"), Some((ip("192.0.2.7"), ip("192.0.2.7"))));
        assert_eq!(block("127.0.0.1"), None);
        assert_eq!(block("::1"), None);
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
            Refusal::WrongCode,
        ];
        let mut codes: Vec<_> = all.iter().map(|r| r.code()).collect();
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), all.len());
    }
}
