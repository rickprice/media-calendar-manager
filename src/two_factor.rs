//! Two-factor sign-in: codes from an authenticator app (TOTP, RFC 6238), and the pages to turn
//! it on and off. Admins must have it, or a passkey (see `passkeys`); anyone else may.
//!
//! The server needs each person's secret to check their codes, so secrets can't be hashed like
//! passwords. They are encrypted (AES-256-GCM) with a key kept in a file outside the database: a
//! copy of the database alone gives nobody a code.

use std::{
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use askama::Template;
use axum::{
    extract::State,
    http::{header, HeaderValue},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
    Form, Router,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use password_auth::verify_password;
use rand::Rng;
use ring::{aead, hmac};
use serde::Deserialize;
use serde_json::json;
use tower_sessions::Session;
use uuid::Uuid;

use crate::{
    access::Access,
    audit::{self, Event, RequestMeta},
    auth::{self, AuthSession},
    csrf,
    error::{render, AppError},
    models::User,
    passkeys, AppState,
};

pub const PATH: &str = "/account/two-factor";
pub const KEY_FILE_VAR: &str = "TWO_FACTOR_KEY_FILE";

/// What authenticator apps show the account under.
const ISSUER: &str = "Media Calendar Manager";
/// A code changes this often. Every authenticator app expects 30 seconds, 6 digits and SHA-1.
const STEP_SECONDS: u64 = 30;
/// Steps either side of now that still work, for clocks that are a little off.
const DRIFT: i64 = 1;
/// The length RFC 4226 recommends.
const SECRET_BYTES: usize = 20;

pub const WRONG_CODE: &str =
    "That code is wrong or already used. Wait for the next one in your authenticator app.";

// ===== The key =====

/// The key that encrypts every secret.
#[derive(Clone)]
pub struct Key(Arc<aead::LessSafeKey>);

impl Key {
    /// From the file `TWO_FACTOR_KEY_FILE` names. Admins can't sign in without two-factor, so
    /// the server doesn't start without a key.
    pub fn from_env() -> Result<Self, String> {
        let path = std::env::var(KEY_FILE_VAR)
            .ok()
            .filter(|path| !path.is_empty())
            .ok_or_else(|| {
                format!(
                    "{KEY_FILE_VAR} must name a file holding the key for two-factor sign-in. Make \
                     one with: openssl rand -base64 32 > two-factor.key (see docs/deployment.md)"
                )
            })?;
        std::fs::read_to_string(&path)
            .map_err(|err| err.to_string())
            .and_then(|text| Self::from_base64(&text))
            .map_err(|err| format!("{KEY_FILE_VAR}: {path}: {err}"))
    }

    /// From 32 random bytes in base64.
    pub fn from_base64(text: &str) -> Result<Self, String> {
        let bytes = STANDARD
            .decode(text.trim())
            .ok()
            .filter(|bytes| bytes.len() == 32)
            .ok_or("this isn't 32 bytes in base64")?;
        let key = aead::UnboundKey::new(&aead::AES_256_GCM, &bytes)
            .map_err(|_| "this key can't be used".to_string())?;
        Ok(Self(Arc::new(aead::LessSafeKey::new(key))))
    }

    /// Encrypts `secret` for `user` alone: moved to another user's row, it doesn't open.
    pub fn seal(&self, user: Uuid, secret: &[u8]) -> Result<Vec<u8>, AppError> {
        let nonce: [u8; aead::NONCE_LEN] = rand::rng().random();
        let mut data = secret.to_vec();
        self.0
            .seal_in_place_append_tag(
                aead::Nonce::assume_unique_for_key(nonce),
                aead::Aad::from(user.as_bytes()),
                &mut data,
            )
            .map_err(|_| AppError::Internal)?;
        Ok([&nonce[..], &data].concat())
    }

    /// The secret inside `sealed`. Fails when the key file isn't the one it was sealed with.
    pub fn open(&self, user: Uuid, sealed: &[u8]) -> Result<Vec<u8>, AppError> {
        let opened = sealed
            .split_at_checked(aead::NONCE_LEN)
            .and_then(|(nonce, data)| {
                let nonce = aead::Nonce::try_assume_unique_for_key(nonce).ok()?;
                let mut data = data.to_vec();
                let secret = self
                    .0
                    .open_in_place(nonce, aead::Aad::from(user.as_bytes()), &mut data)
                    .ok()?;
                Some(secret.to_vec())
            });
        opened.ok_or_else(|| {
            tracing::error!(
                %user,
                "a two-factor secret doesn't open with the key in {KEY_FILE_VAR}: is it the same key as before?"
            );
            AppError::Internal
        })
    }
}

// ===== Codes =====

/// The 30-second step it is now.
pub fn step_now() -> i64 {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    (seconds / STEP_SECONDS) as i64
}

/// The code `secret` gives at `step` (RFC 6238 over RFC 4226).
pub fn code_at(secret: &[u8], step: i64) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, secret);
    let tag = hmac::sign(&key, &step.to_be_bytes());
    let tag = tag.as_ref();
    let at = usize::from(tag[19] & 0x0f);
    let number = u32::from_be_bytes([tag[at] & 0x7f, tag[at + 1], tag[at + 2], tag[at + 3]]);
    format!("{:06}", number % 1_000_000)
}

/// The step whose code was `typed`, near `now` and later than the last one used.
pub fn matching_step(secret: &[u8], typed: &str, now: i64, last_used: Option<i64>) -> Option<i64> {
    let typed: String = typed.chars().filter(|c| !c.is_whitespace()).collect();
    (now - DRIFT..=now + DRIFT)
        .filter(|step| last_used.is_none_or(|last| *step > last))
        .find(|step| csrf::same(code_at(secret, *step).as_bytes(), typed.as_bytes()))
}

/// Base32 without padding (RFC 4648), which authenticator apps read secrets in.
fn base32(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    bytes
        .chunks(5)
        .flat_map(|chunk| {
            let mut five = [0u8; 8];
            five[3..3 + chunk.len()].copy_from_slice(chunk);
            let bits = u64::from_be_bytes(five);
            (0..(chunk.len() * 8).div_ceil(5))
                .map(move |i| char::from(ALPHABET[(bits >> (35 - 5 * i)) as usize & 31]))
        })
        .collect()
}

/// What the QR code says: the account and its secret.
fn otpauth(login_name: &str, secret: &str) -> String {
    let issuer = ISSUER.replace(' ', "%20");
    // Login names hold only letters, digits and . _ @ -
    let account = login_name.replace('@', "%40");
    // SHA-1, 6 digits and 30 seconds are the defaults; leaving them out keeps the code easy to scan.
    format!("otpauth://totp/{issuer}:{account}?secret={secret}&issuer={issuer}")
}

// ===== Pages =====

#[derive(Template)]
#[template(path = "two_factor.html")]
struct TwoFactorPage {
    error: Option<&'static str>,
    csrf_token: String,
    /// Whether codes are on.
    on: bool,
    required: bool,
    passkeys_offered: bool,
    passkeys: Vec<passkeys::Row>,
}

#[derive(Template)]
#[template(path = "two_factor_setup.html")]
struct SetupPage {
    error: Option<&'static str>,
    csrf_token: String,
    /// The QR code as an SVG in base64.
    qr: String,
    /// The secret in groups of four, to type in by hand.
    secret: String,
}

#[derive(Debug, Deserialize)]
struct WithPassword {
    csrf_token: String,
    current_password: String,
}

#[derive(Debug, Deserialize)]
struct WithCode {
    csrf_token: String,
    code: String,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route(PATH, get(show))
        .route(&format!("{PATH}/start"), post(start))
        .route(&format!("{PATH}/confirm"), post(confirm))
        .route(&format!("{PATH}/off"), post(turn_off))
}

/// The signed-in user. These pages can't use `SignedIn`, which sends admins without two-factor
/// here.
pub async fn user(auth: &AuthSession) -> Result<User, Response> {
    match auth.user().await {
        None => Err(Redirect::to("/login").into_response()),
        Some(user) if user.must_change_password => {
            Err(Redirect::to("/account/password").into_response())
        }
        Some(user) => Ok(user),
    }
}

pub async fn page(
    state: &AppState,
    session: &Session,
    user: &User,
    error: Option<&'static str>,
) -> Result<Response, AppError> {
    let mut conn = state.pool.acquire().await?;
    let access = Access::load(&mut conn, user.pkid).await?;
    render(TwoFactorPage {
        error,
        csrf_token: csrf::token(session).await?,
        on: user.codes_since.is_some(),
        required: access.is_admin() && !user.two_factor(),
        passkeys_offered: state.passkeys.is_some(),
        passkeys: passkeys::list(&mut conn, user).await?,
    })
}

async fn show(
    State(state): State<AppState>,
    auth: AuthSession,
    session: Session,
) -> Result<Response, AppError> {
    match user(&auth).await {
        Ok(user) => page(&state, &session, &user, None).await,
        Err(elsewhere) => Ok(elsewhere),
    }
}

pub fn password_is(user: &User, typed: &str) -> bool {
    user.password_hash
        .as_deref()
        .is_some_and(|hash| verify_password(typed, hash).is_ok())
}

pub const WRONG_PASSWORD: &str = "Your current password is wrong.";

/// Makes a new secret and shows its QR code, on this response only. Starting again makes
/// another, so a secret someone else may have seen is never the one confirmed.
async fn start(
    State(state): State<AppState>,
    auth: AuthSession,
    session: Session,
    meta: RequestMeta,
    Form(form): Form<WithPassword>,
) -> Result<Response, AppError> {
    csrf::verify(&session, &form.csrf_token).await?;
    let user = match user(&auth).await {
        Ok(user) => user,
        Err(elsewhere) => return Ok(elsewhere),
    };
    if !password_is(&user, &form.current_password) {
        return page(&state, &session, &user, Some(WRONG_PASSWORD)).await;
    }
    let secret: [u8; SECRET_BYTES] = rand::rng().random();
    let sealed = state.two_factor_key.seal(user.pkid, &secret)?;
    let mut tx = audit::begin(&state.pool, Some(user.pkid), &meta).await?;
    let started = sqlx::query!(
        "UPDATE users SET totp_secret_enc = $2 WHERE pkid = $1 AND totp_confirmed_at IS NULL",
        user.pkid,
        sealed
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    tx.commit().await?;
    if started == 0 {
        return Ok(Redirect::to(PATH).into_response()); // already on
    }
    setup_page(&session, &user, &secret, None).await
}

async fn setup_page(
    session: &Session,
    user: &User,
    secret: &[u8],
    error: Option<&'static str>,
) -> Result<Response, AppError> {
    let secret = base32(secret);
    let qr = field_label::qr::text_svg(&otpauth(&user.login_name, &secret), 300)
        .map_err(|_| AppError::Internal)?;
    let mut response = render(SetupPage {
        error,
        csrf_token: csrf::token(session).await?,
        qr: STANDARD.encode(qr),
        secret: secret
            .as_bytes()
            .chunks(4)
            .map(String::from_utf8_lossy)
            .collect::<Vec<_>>()
            .join(" "),
    })?;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

/// Turns two-factor on once a first code proves the app holds the secret.
async fn confirm(
    State(state): State<AppState>,
    auth: AuthSession,
    session: Session,
    meta: RequestMeta,
    Form(form): Form<WithCode>,
) -> Result<Response, AppError> {
    csrf::verify(&session, &form.csrf_token).await?;
    let user = match user(&auth).await {
        Ok(user) => user,
        Err(elsewhere) => return Ok(elsewhere),
    };
    let mut tx = audit::begin(&state.pool, Some(user.pkid), &meta).await?;
    let sealed = sqlx::query_scalar!(
        r#"SELECT totp_secret_enc AS "sealed!" FROM users
            WHERE pkid = $1 AND totp_secret_enc IS NOT NULL AND totp_confirmed_at IS NULL
              FOR UPDATE"#,
        user.pkid
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(sealed) = sealed else {
        return Ok(Redirect::to(PATH).into_response()); // already on, or never started
    };
    let secret = state.two_factor_key.open(user.pkid, &sealed)?;
    let Some(step) = matching_step(&secret, &form.code, step_now(), None) else {
        drop(tx);
        return setup_page(&session, &user, &secret, Some(WRONG_CODE)).await;
    };
    sqlx::query!(
        "UPDATE users SET totp_confirmed_at = now(), totp_last_step = $2 WHERE pkid = $1",
        user.pkid,
        step
    )
    .execute(&mut *tx)
    .await?;
    record(&mut tx, &meta, &user, "auth.two_factor_on").await?;
    tx.commit().await?;

    // Sessions are tied to this too: this one goes on, any other ends.
    auth::go_on(&auth, user.pkid).await?;
    Ok(Redirect::to("/dashboard").into_response())
}

/// Turns two-factor off, also the way to move it to a new phone. An admin's next click asks them
/// to set it up again.
async fn turn_off(
    State(state): State<AppState>,
    auth: AuthSession,
    session: Session,
    meta: RequestMeta,
    Form(form): Form<WithPassword>,
) -> Result<Response, AppError> {
    csrf::verify(&session, &form.csrf_token).await?;
    let user = match user(&auth).await {
        Ok(user) => user,
        Err(elsewhere) => return Ok(elsewhere),
    };
    if !password_is(&user, &form.current_password) {
        return page(&state, &session, &user, Some(WRONG_PASSWORD)).await;
    }
    let mut tx = audit::begin(&state.pool, Some(user.pkid), &meta).await?;
    clear_codes(&mut tx, user.pkid).await?;
    record(&mut tx, &meta, &user, "auth.two_factor_off").await?;
    tx.commit().await?;
    auth::go_on(&auth, user.pkid).await?;
    Ok(Redirect::to(PATH).into_response())
}

/// Forgets a user's secret and passkeys, inside the caller's audit transaction. False when there
/// were none.
pub async fn reset(conn: &mut sqlx::PgConnection, user: Uuid) -> Result<bool, sqlx::Error> {
    let codes = clear_codes(conn, user).await?;
    let passkeys = passkeys::remove_all(conn, user).await?;
    Ok(codes || passkeys)
}

async fn clear_codes(conn: &mut sqlx::PgConnection, user: Uuid) -> Result<bool, sqlx::Error> {
    let cleared = sqlx::query!(
        "UPDATE users
            SET totp_secret_enc = NULL, totp_confirmed_at = NULL, totp_last_step = NULL
          WHERE pkid = $1 AND totp_secret_enc IS NOT NULL",
        user
    )
    .execute(conn)
    .await?;
    Ok(cleared.rows_affected() > 0)
}

async fn record(
    conn: &mut sqlx::PgConnection,
    meta: &RequestMeta,
    user: &User,
    action: &str,
) -> Result<(), sqlx::Error> {
    audit::record(
        conn,
        meta,
        Event {
            action,
            actor: Some(user.pkid),
            user: Some(user.pkid),
            details: json!({}),
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The secret of RFC 6238's SHA-1 test vectors.
    const RFC: &[u8] = b"12345678901234567890";

    #[test]
    fn codes_match_the_rfcs_test_vectors() {
        // Its codes have 8 digits; ours are their last 6.
        for (seconds, code) in [
            (59, "287082"),
            (1_111_111_109, "081804"),
            (1_111_111_111, "050471"),
            (1_234_567_890, "005924"),
            (2_000_000_000, "279037"),
            (20_000_000_000, "353130"),
        ] {
            assert_eq!(code_at(RFC, seconds / 30), code, "at {seconds}");
        }
    }

    #[test]
    fn a_code_works_a_step_early_or_late_but_no_further() {
        for (step, works) in [
            (98, false),
            (99, true),
            (100, true),
            (101, true),
            (102, false),
        ] {
            let found = matching_step(RFC, &code_at(RFC, step), 100, None);
            assert_eq!(found, works.then_some(step));
        }
    }

    #[test]
    fn a_code_and_older_ones_stop_working_once_used() {
        assert_eq!(matching_step(RFC, &code_at(RFC, 100), 100, Some(100)), None);
        assert_eq!(matching_step(RFC, &code_at(RFC, 99), 100, Some(100)), None);
        assert_eq!(
            matching_step(RFC, &code_at(RFC, 101), 100, Some(100)),
            Some(101)
        );
    }

    #[test]
    fn spaces_in_a_code_are_ignored_and_other_text_is_refused() {
        let code = code_at(RFC, 100);
        let spaced = format!(" {} {} ", &code[..3], &code[3..]);
        assert_eq!(matching_step(RFC, &spaced, 100, None), Some(100));
        for wrong in ["", "12345", "abcdef", &code[1..]] {
            assert_eq!(matching_step(RFC, wrong, 100, None), None, "{wrong}");
        }
    }

    #[test]
    fn base32_matches_the_rfcs_examples() {
        for (plain, encoded) in [
            ("", ""),
            ("f", "MY"),
            ("fo", "MZXQ"),
            ("foo", "MZXW6"),
            ("foob", "MZXW6YQ"),
            ("fooba", "MZXW6YTB"),
            ("foobar", "MZXW6YTBOI"),
        ] {
            assert_eq!(base32(plain.as_bytes()), encoded);
        }
    }

    #[test]
    fn a_sealed_secret_opens_only_for_its_user_and_key() {
        let key = Key::from_base64(&STANDARD.encode([7; 32])).unwrap();
        let user = Uuid::new_v4();
        let sealed = key.seal(user, RFC).unwrap();
        assert!(!sealed.windows(RFC.len()).any(|part| part == RFC));
        assert_ne!(sealed, key.seal(user, RFC).unwrap(), "a fresh nonce");
        assert_eq!(key.open(user, &sealed).unwrap(), RFC);
        assert!(key.open(Uuid::new_v4(), &sealed).is_err());
        let other = Key::from_base64(&STANDARD.encode([8; 32])).unwrap();
        assert!(other.open(user, &sealed).is_err());
        assert!(key.open(user, b"short").is_err());
    }

    #[test]
    fn a_key_is_32_bytes_in_base64() {
        assert!(Key::from_base64(&format!("{}\n", STANDARD.encode([1; 32]))).is_ok());
        assert!(Key::from_base64(&STANDARD.encode([1; 16])).is_err());
        assert!(Key::from_base64("not base64").is_err());
    }
}
