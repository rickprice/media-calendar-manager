//! Passkeys (WebAuthn): signing in with a phone, laptop or security key. The device checks its
//! owner itself (user verification is always required), so a passkey takes the place of both the
//! password and the code.
//!
//! A passkey belongs to one web address, so they need `PUBLIC_URL`; without it none are offered.
//! That is also what makes them hard to phish: another site can't ask for this one's.

use std::sync::Arc;

use askama::Template;
use axum::{
    extract::State,
    http::header,
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
    Form, Router,
};
use serde::Deserialize;
use serde_json::json;
use tower_sessions::Session;
use uuid::Uuid;
use webauthn_rs::prelude::{
    CreationChallengeResponse, DiscoverableAuthentication, Passkey, PasskeyRegistration,
    PublicKeyCredential, RegisterPublicKeyCredential, Url, Webauthn, WebauthnBuilder,
};
use webauthn_rs_proto::{
    AuthenticatorAttachment, PublicKeyCredentialHints, ResidentKeyRequirement,
};

use crate::{
    audit::{self, Event, RequestMeta},
    auth::{self, AuthSession},
    browser_headers, csrf,
    error::{render, AppError},
    models::User,
    two_factor::{self, password_is, WRONG_PASSWORD},
    AppState,
};

pub const PUBLIC_URL_VAR: &str = "PUBLIC_URL";
const SCRIPT: &str = include_str!("../static/passkeys.js");

/// Where the session keeps the challenge a browser has yet to answer. Each is used once.
const SIGNING_IN: &str = "passkey_sign_in";
const ADDING: &str = "passkey_adding";

/// This site as passkeys know it.
#[derive(Clone)]
pub struct Site(Arc<Webauthn>);

impl Site {
    /// From `PUBLIC_URL`; None when it isn't set.
    pub fn from_env() -> Result<Option<Self>, String> {
        std::env::var(PUBLIC_URL_VAR)
            .ok()
            .filter(|url| !url.is_empty())
            .map(|url| Self::new(&url).map_err(|err| format!("{PUBLIC_URL_VAR}: {err}")))
            .transpose()
    }

    /// The address people type to open the app, such as `https://calendar.example.com`.
    pub fn new(url: &str) -> Result<Self, String> {
        let url = Url::parse(url).map_err(|err| format!("{url}: {err}"))?;
        let host = url
            .domain()
            .ok_or("passkeys need a name, not an IP address")?;
        if url.scheme() != "https" && host != "localhost" {
            return Err("browsers only allow passkeys over https".into());
        }
        WebauthnBuilder::new(host, &url)
            .and_then(|builder| builder.rp_name("Media Calendar Manager").build())
            .map(|site| Self(Arc::new(site)))
            .map_err(|err| err.to_string())
    }

    /// Checks `answer` against the challenge it answers and `passkey`; returns the passkey as it
    /// is after this use, or None when it doesn't prove anything.
    pub fn check(
        &self,
        answer: &PublicKeyCredential,
        challenge: DiscoverableAuthentication,
        mut passkey: Passkey,
    ) -> Option<Passkey> {
        let used = self
            .0
            .finish_discoverable_authentication_v2(answer, challenge, &passkey)
            .inspect_err(|err| tracing::warn!(%err, "a passkey was refused"))
            .ok()?;
        passkey.update_credential(&used);
        Some(passkey)
    }

    /// The user and credential `answer` claims, not yet checked.
    pub fn claimed(&self, answer: &PublicKeyCredential) -> Option<(Uuid, Vec<u8>)> {
        let (user, id) = self.0.identify_discoverable_authentication(answer).ok()?;
        Some((user, id.to_vec()))
    }
}

/// What the sign-in buttons hand to the browser. Both carry the same challenge.
pub struct SignInOptions {
    /// The browser offers whatever it likes, usually this device first.
    pub any: String,
    /// Asks the browser to go straight to its QR code for a phone. The browser draws the code
    /// itself and may ignore the request, so this is only ever a shortcut.
    pub phone: String,
}

/// The options for the "Sign in with a passkey" buttons, with their challenge kept in the
/// session. None when passkeys aren't set up on this server.
pub async fn sign_in_options(
    state: &AppState,
    session: &Session,
) -> Result<Option<SignInOptions>, AppError> {
    let Some(site) = &state.passkeys else {
        return Ok(None);
    };
    let (mut options, challenge) = site.0.start_discoverable_authentication().map_err(failed)?;
    session.insert(SIGNING_IN, challenge).await?;
    let any = to_json(&options.public_key)?;
    options.public_key.hints = Some(vec![PublicKeyCredentialHints::Hybrid]);
    let phone = to_json(&options.public_key)?;
    Ok(Some(SignInOptions { any, phone }))
}

/// The challenge of [`sign_in_options`], taken out of the session.
pub async fn take_challenge(
    session: &Session,
) -> Result<Option<DiscoverableAuthentication>, AppError> {
    Ok(session.remove(SIGNING_IN).await?)
}

fn failed(err: impl std::fmt::Display) -> AppError {
    tracing::error!(%err, "passkey");
    AppError::Internal
}

fn to_json(value: &impl serde::Serialize) -> Result<String, AppError> {
    serde_json::to_string(value).map_err(failed)
}

// ===== Your own passkeys =====

pub struct Row {
    pub pkid: Uuid,
    pub name: String,
    pub created: String,
    pub last_used: Option<String>,
}

/// `user`'s passkeys, with times in their own zone.
pub async fn list(conn: &mut sqlx::PgConnection, user: &User) -> Result<Vec<Row>, sqlx::Error> {
    sqlx::query_as!(
        Row,
        r#"SELECT pkid, name, to_char(created_at AT TIME ZONE $2, $3) AS "created!",
                  to_char(last_used_at AT TIME ZONE $2, $3) AS last_used
             FROM passkeys WHERE user_id = $1 AND archived_at IS NULL ORDER BY created_at"#,
        user.pkid,
        user.time_zone,
        crate::admin::SHOW_TIME
    )
    .fetch_all(conn)
    .await
}

/// Removes every passkey of `user`, inside the caller's audit transaction. False when none.
pub async fn remove_all(conn: &mut sqlx::PgConnection, user: Uuid) -> Result<bool, sqlx::Error> {
    let removed = sqlx::query!(
        "UPDATE passkeys SET archived_at = now() WHERE user_id = $1 AND archived_at IS NULL",
        user
    )
    .execute(conn)
    .await?;
    Ok(removed.rows_affected() > 0)
}

#[derive(Template)]
#[template(path = "passkey_new.html")]
struct NewPage {
    options: String,
    phone: bool,
    csrf_token: String,
}

#[derive(Debug, Deserialize)]
struct StartForm {
    csrf_token: String,
    current_password: String,
    /// Which button was pressed.
    #[serde(default)]
    keep_on: KeepOn,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum KeepOn {
    /// Wherever the person picks in the browser's own window.
    #[default]
    Any,
    /// A phone, by scanning the browser's QR code.
    Phone,
}

#[derive(Debug, Deserialize)]
struct NewForm {
    csrf_token: String,
    name: String,
    credential: String,
}

#[derive(Debug, Deserialize)]
struct RemoveForm {
    csrf_token: String,
    current_password: String,
    passkey: Uuid,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/passkeys.js", get(script))
        .route("/account/passkeys/start", post(start))
        .route("/account/passkeys", post(add))
        .route("/account/passkeys/remove", post(remove))
}

async fn script() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        SCRIPT,
    )
}

/// After the password, the page whose button makes the passkey.
async fn start(
    State(state): State<AppState>,
    auth: AuthSession,
    session: Session,
    Form(form): Form<StartForm>,
) -> Result<Response, AppError> {
    csrf::verify(&session, &form.csrf_token).await?;
    let user = match two_factor::user(&auth).await {
        Ok(user) => user,
        Err(elsewhere) => return Ok(elsewhere),
    };
    let site = state.passkeys.as_ref().ok_or(AppError::NotFound)?;
    if !password_is(&user, &form.current_password) {
        return two_factor::page(&state, &session, &user, Some(WRONG_PASSWORD)).await;
    }
    let have = sqlx::query_scalar!(
        "SELECT credential_id FROM passkeys WHERE user_id = $1 AND archived_at IS NULL",
        user.pkid
    )
    .fetch_all(&state.pool)
    .await?;
    let (mut options, challenge) = site
        .0
        .start_passkey_registration(
            user.pkid,
            &user.login_name,
            &user.display_name,
            Some(have.into_iter().map(Into::into).collect()),
        )
        .map_err(failed)?;
    session.insert(ADDING, challenge).await?;
    findable(&mut options);
    let phone = form.keep_on == KeepOn::Phone;
    if phone {
        prefer_phone(&mut options);
    }
    let page = render(NewPage {
        options: to_json(&options.public_key)?,
        phone,
        csrf_token: csrf::token(&session).await?,
    })?;
    Ok(browser_headers::with_own_script(page))
}

/// Asks the device to keep the account's name with the passkey, so signing in with it needs no
/// login name typed.
fn findable(options: &mut CreationChallengeResponse) {
    if let Some(selection) = &mut options.public_key.authenticator_selection {
        selection.resident_key = Some(ResidentKeyRequirement::Required);
        selection.require_resident_key = true;
    }
}

/// Asks the browser for its phone QR code. Browsers that don't know the hint still leave out
/// this device, which gets them to the same choice.
fn prefer_phone(options: &mut CreationChallengeResponse) {
    options.public_key.hints = Some(vec![PublicKeyCredentialHints::Hybrid]);
    if let Some(selection) = &mut options.public_key.authenticator_selection {
        selection.authenticator_attachment = Some(AuthenticatorAttachment::CrossPlatform);
    }
}

async fn add(
    State(state): State<AppState>,
    auth: AuthSession,
    session: Session,
    meta: RequestMeta,
    Form(form): Form<NewForm>,
) -> Result<Response, AppError> {
    csrf::verify(&session, &form.csrf_token).await?;
    let user = match two_factor::user(&auth).await {
        Ok(user) => user,
        Err(elsewhere) => return Ok(elsewhere),
    };
    let site = state.passkeys.as_ref().ok_or(AppError::NotFound)?;
    let Some(challenge) = session.remove::<PasskeyRegistration>(ADDING).await? else {
        return Ok(Redirect::to(two_factor::PATH).into_response());
    };
    let answer: RegisterPublicKeyCredential =
        serde_json::from_str(&form.credential).map_err(|_| AppError::BadRequest)?;
    let passkey = match site.0.finish_passkey_registration(&answer, &challenge) {
        Ok(passkey) => passkey,
        Err(err) => {
            tracing::warn!(%err, "a new passkey was refused");
            let error = Some("That passkey couldn't be added. Try again.");
            return two_factor::page(&state, &session, &user, error).await;
        }
    };
    let name = match form.name.trim() {
        "" => "Passkey".to_string(),
        typed => typed.chars().take(100).collect(),
    };
    let mut tx = audit::begin(&state.pool, Some(user.pkid), &meta).await?;
    sqlx::query!(
        "INSERT INTO passkeys (user_id, name, credential_id, credential) VALUES ($1, $2, $3, $4)",
        user.pkid,
        name,
        passkey.cred_id().as_slice(),
        serde_json::to_value(&passkey).map_err(failed)?
    )
    .execute(&mut *tx)
    .await?;
    record(&mut tx, &meta, &user, "auth.passkey_added", &name).await?;
    tx.commit().await?;
    auth::go_on(&auth, user.pkid).await?;
    Ok(Redirect::to(two_factor::PATH).into_response())
}

async fn remove(
    State(state): State<AppState>,
    auth: AuthSession,
    session: Session,
    meta: RequestMeta,
    Form(form): Form<RemoveForm>,
) -> Result<Response, AppError> {
    csrf::verify(&session, &form.csrf_token).await?;
    let user = match two_factor::user(&auth).await {
        Ok(user) => user,
        Err(elsewhere) => return Ok(elsewhere),
    };
    if !password_is(&user, &form.current_password) {
        return two_factor::page(&state, &session, &user, Some(WRONG_PASSWORD)).await;
    }
    let mut tx = audit::begin(&state.pool, Some(user.pkid), &meta).await?;
    let name = sqlx::query_scalar!(
        "UPDATE passkeys SET archived_at = now()
          WHERE pkid = $1 AND user_id = $2 AND archived_at IS NULL RETURNING name",
        form.passkey,
        user.pkid
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;
    record(&mut tx, &meta, &user, "auth.passkey_removed", &name).await?;
    tx.commit().await?;
    auth::go_on(&auth, user.pkid).await?;
    Ok(Redirect::to(two_factor::PATH).into_response())
}

async fn record(
    conn: &mut sqlx::PgConnection,
    meta: &RequestMeta,
    user: &User,
    action: &str,
    name: &str,
) -> Result<(), sqlx::Error> {
    audit::record(
        conn,
        meta,
        Event {
            action,
            actor: Some(user.pkid),
            user: Some(user.pkid),
            details: json!({ "name": name }),
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passkeys_need_a_name_and_https() {
        assert!(Site::new("https://calendar.example.com").is_ok());
        assert!(Site::new("http://localhost:3000").is_ok());
        for wrong in [
            "http://calendar.example.com",
            "https://192.0.2.1",
            "calendar",
        ] {
            assert!(Site::new(wrong).is_err(), "{wrong}");
        }
    }
}
