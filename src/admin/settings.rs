//! The app's settings page (admins only). One setting so far: the file root, the folder on the
//! server that asset files and model thumbnails are found below.

use askama::Template;
use axum::{
    extract::{Query, State},
    response::{IntoResponse, Redirect, Response},
    routing::get,
    Form, Router,
};
use serde::Deserialize;
use tower_sessions::Session;

use crate::{
    audit::RequestMeta,
    auth::SignedIn,
    crud::write::{self, Need},
    csrf,
    error::{render, AppError},
    files, AppState,
};

const PATH: &str = "/admin/settings";

pub fn routes() -> Router<AppState> {
    Router::new().route(PATH, get(show).post(save))
}

#[derive(Template)]
#[template(path = "admin/settings.html")]
struct SettingsPage {
    csrf_token: String,
    /// What is saved here, as it would be typed.
    saved_root: String,
    /// FILE_ROOT, which wins over the saved one, when set.
    env_root: Option<String>,
    /// Whether the root in effect is a folder the server can read.
    root_found: Option<bool>,
    notice: Option<&'static str>,
    error: Option<String>,
}

#[derive(Deserialize)]
struct SettingsForm {
    csrf_token: String,
    #[serde(default)]
    file_root: String,
}

async fn page(
    state: &AppState,
    session: &Session,
    typed: Option<String>,
    notice: Option<&'static str>,
    error: Option<String>,
) -> Result<Response, AppError> {
    let mut conn = state.pool.acquire().await?;
    let saved = sqlx::query_scalar!("SELECT file_root FROM app_settings")
        .fetch_one(&mut *conn)
        .await?;
    let root = files::root(&mut conn).await?;
    let root_found = match root {
        Some(root) => Some(
            tokio::fs::metadata(&root.path)
                .await
                .is_ok_and(|m| m.is_dir()),
        ),
        None => None,
    };
    render(SettingsPage {
        csrf_token: csrf::token(session).await?,
        saved_root: typed.unwrap_or_else(|| saved.unwrap_or_default()),
        env_root: files::env_root(),
        root_found,
        notice,
        error,
    })
}

#[derive(Deserialize)]
struct Saved {
    saved: Option<String>,
}

async fn show(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    Query(query): Query<Saved>,
) -> Result<Response, AppError> {
    signed_in.access.require_admin()?;
    let notice = query.saved.is_some().then_some("Saved.");
    page(&state, &session, None, notice, None).await
}

async fn save(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Form(form): Form<SettingsForm>,
) -> Result<Response, AppError> {
    let mut tx = write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        &form.csrf_token,
        Need::Admin,
    )
    .await?;
    let root = files::tidy_root(&form.file_root);
    let saved = sqlx::query!("UPDATE app_settings SET file_root = $1", root)
        .execute(&mut *tx)
        .await;
    if let Err(err) = saved {
        drop(tx);
        let message = write::refusal_message(&err, |name| {
            (name == "app_settings_file_root_ok").then_some(
                "Give a full folder path on the server, starting with /, without . or .. parts.",
            )
        })
        .ok_or(AppError::Database(err))?;
        return page(&state, &session, Some(form.file_root), None, Some(message)).await;
    }
    tx.commit().await?;
    Ok(Redirect::to(&format!("{PATH}?saved=1")).into_response())
}
