//! The app's settings page (admins only): the file root, the folder on the server that asset
//! files and model thumbnails are found below, and the address of the slate and timecode page
//! (field-label-tools' web page) that shoots link to. Also "Move a folder": after a folder is
//! moved on the NAS, every path the app saves inside it follows, in one step.

use askama::Template;
use axum::{
    extract::{Query, State},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
    Form, Router,
};
use serde::Deserialize;
use sqlx::PgConnection;
use tower_sessions::Session;

use crate::{
    audit::RequestMeta,
    auth::SignedIn,
    crud::write::{self, Need},
    csrf,
    error::{render, AppError},
    files, release_forms, AppState,
};

const PATH: &str = "/admin/settings";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(PATH, get(show).post(save))
        .route(MOVE_PATH, post(move_folder))
        .route(SLATE_PATH, post(save_slate_page))
        .route(COMPANY_PATH, post(save_company))
        .route(FOLDERS_PATH, post(make_folders))
        .route(GOOGLE_PATH, post(save_google))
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
    /// How many saved paths the last move changed.
    moved: Option<u64>,
    /// The move as typed, and why it was refused.
    move_from: String,
    move_to: String,
    move_error: Option<String>,
    /// The slate page's address, as saved or typed, and why it was refused.
    slate_page: String,
    slate_error: Option<String>,
    /// The Producer on release forms, as saved or typed, and why it was refused.
    company_name: String,
    company_address: String,
    company_error: Option<String>,
    /// The address Google calendars are shared with, when the server has an account's key.
    google_account: Option<String>,
    google_key_var: &'static str,
    /// Minutes between reads of Google, as saved or typed, and why it was refused.
    google_minutes: String,
    google_error: Option<&'static str>,
    /// Which wording each release form prints with.
    wordings: Vec<release_forms::Status>,
    fields: &'static [(&'static str, &'static str)],
    /// Where things are on the NAS: what it is, and its folder (full, when the root is set).
    places: Vec<(String, String)>,
    /// What "Create missing folders" made, and what it couldn't.
    made: Option<crate::standard_folders::Made>,
}

#[derive(Deserialize)]
struct SettingsForm {
    csrf_token: String,
    #[serde(default)]
    file_root: String,
}

/// What the page shows besides the saved root.
#[derive(Default)]
struct Shown {
    notice: Option<&'static str>,
    error: Option<String>,
    moved: Option<u64>,
    move_from: String,
    move_to: String,
    move_error: Option<String>,
    slate_page: Option<String>,
    slate_error: Option<String>,
    /// The company as typed, when it was refused.
    company: Option<(String, String)>,
    company_error: Option<String>,
    /// The minutes between reads of Google as typed, when they were refused.
    google_minutes: Option<String>,
    /// What "Create missing folders" made.
    made: Option<crate::standard_folders::Made>,
}

async fn page(
    state: &AppState,
    session: &Session,
    typed: Option<String>,
    shown: Shown,
) -> Result<Response, AppError> {
    let mut conn = state.pool.acquire().await?;
    let settings = sqlx::query!(
        "SELECT file_root, slate_page_url, company_name, company_address, google_pull_minutes
           FROM app_settings"
    )
    .fetch_one(&mut *conn)
    .await?;
    let wordings = release_forms::statuses(&mut conn).await?;
    let (company_name, company_address) = shown.company.unwrap_or((
        settings.company_name.unwrap_or_default(),
        settings.company_address.unwrap_or_default(),
    ));
    let saved = settings.file_root;
    let root = files::root(&mut conn).await?;
    let places = places(&mut conn, root.as_ref().map(|r| r.path.as_str())).await?;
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
        notice: shown.notice,
        error: shown.error,
        moved: shown.moved,
        move_from: shown.move_from,
        move_to: shown.move_to,
        move_error: shown.move_error,
        slate_page: shown
            .slate_page
            .or(settings.slate_page_url)
            .unwrap_or_default(),
        slate_error: shown.slate_error,
        company_name,
        company_address,
        company_error: shown.company_error,
        google_account: state.google.as_ref().map(|g| g.email().to_string()),
        google_key_var: crate::google::KEY_FILE_VAR,
        google_error: shown.google_minutes.is_some().then_some(GOOGLE_REFUSED),
        google_minutes: shown.google_minutes.unwrap_or_else(|| {
            settings
                .google_pull_minutes
                .map(|m| m.to_string())
                .unwrap_or_default()
        }),
        wordings,
        fields: &release_forms::FIELDS,
        places,
        made: shown.made,
    })
}

/// The folders the app reads from or files into, for "Where things are": the fixed ones, then
/// each live calendar's inbox. Full paths when the root is set.
async fn places(
    conn: &mut sqlx::PgConnection,
    root: Option<&str>,
) -> Result<Vec<(String, String)>, sqlx::Error> {
    let full = |relative: &str| match root {
        Some(root) => files::full_path(root, relative),
        None => relative.to_string(),
    };
    let mut places = vec![
        (
            "Paperwork inbox: scans of signed release forms and folder cover sheets. Each is \
             filed by its QR code, by itself."
                .to_string(),
            full(crate::paperwork::INBOX),
        ),
        (
            "Signed talent releases, one folder per person".to_string(),
            full("_company/paperwork/talent"),
        ),
        (
            "Signed location releases, one folder per place".to_string(),
            full("_company/paperwork/locations"),
        ),
        (
            "Release form wording, to replace the built-in wording (see Release forms below)"
                .to_string(),
            full(release_forms::FORMS_DIR),
        ),
    ];
    let calendars = sqlx::query!(
        r#"SELECT name, folder_path AS "folder_path!" FROM calendars
            WHERE archived_at IS NULL AND folder_path IS NOT NULL ORDER BY name"#
    )
    .fetch_all(conn)
    .await?;
    for c in calendars {
        places.push((
            format!(
                "{} inbox: anything else (footage, music, a release photographed on a phone). \
                 Listed on Found files, where it is filed by hand; Found files can upload here.",
                c.name
            ),
            full(&format!("{}/inbox", c.folder_path)),
        ));
    }
    Ok(places)
}

#[derive(Deserialize)]
struct Saved {
    saved: Option<String>,
    moved: Option<u64>,
}

async fn show(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    Query(query): Query<Saved>,
) -> Result<Response, AppError> {
    signed_in.access.require_admin()?;
    let shown = Shown {
        notice: query.saved.is_some().then_some("Saved."),
        moved: query.moved,
        ..Shown::default()
    };
    page(&state, &session, None, shown).await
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
        let shown = Shown {
            error: Some(message),
            ..Shown::default()
        };
        return page(&state, &session, Some(form.file_root), shown).await;
    }
    tx.commit().await?;
    // A new root gets the standard folders straight away (an empty one too: an admin chose it).
    if let Err(err) = crate::standard_folders::make_missing(&state.pool, false).await {
        tracing::warn!("making the standard folders failed: {err:?}");
    }
    Ok(Redirect::to(&format!("{PATH}?saved=1")).into_response())
}

const FOLDERS_PATH: &str = "/admin/settings/make-folders";

#[derive(Deserialize)]
struct CsrfForm {
    csrf_token: String,
}

/// "Create missing folders": makes the standard folders that aren't on the NAS, and says which.
async fn make_folders(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    Form(form): Form<CsrfForm>,
) -> Result<Response, AppError> {
    csrf::verify(&session, &form.csrf_token).await?;
    signed_in.access.require_admin()?;
    let shown = match crate::standard_folders::make_missing(&state.pool, false).await? {
        Some(made) => Shown {
            made: Some(made),
            ..Shown::default()
        },
        None => Shown {
            error: Some(
                "There is no file root, or the server can't see it. Set it above, and check the \
                 NAS is mounted."
                    .into(),
            ),
            ..Shown::default()
        },
    };
    page(&state, &session, None, shown).await
}

const MOVE_PATH: &str = "/admin/settings/move-folder";

#[derive(Deserialize)]
struct MoveForm {
    csrf_token: String,
    #[serde(default)]
    from: String,
    #[serde(default)]
    to: String,
}

/// After a folder was moved on the NAS: every saved path at or inside `from` (calendar, series,
/// video, appointment, person, place and paperwork folders, video projects, asset files, found
/// files, signed forms, scans, model thumbnails) now starts with
/// `to` instead, in one audited transaction. The app moves no files itself, so the new folder
/// must already be there.
async fn move_folder(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Form(form): Form<MoveForm>,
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
    let root = files::root(&mut tx).await?;
    let root_path = root.as_ref().map(|r| r.path.as_str());
    let tidy = |typed: &str| {
        files::tidy(Some(typed.to_string()), root_path).map(|p| p.trim_end_matches('/').to_string())
    };
    let (from, to) = (tidy(&form.from), tidy(&form.to));
    let refused = |message: &str| Shown {
        move_from: form.from.clone(),
        move_to: form.to.clone(),
        move_error: Some(message.to_string()),
        ..Shown::default()
    };
    let (Some(from), Some(to)) = (from, to) else {
        drop(tx);
        return page(&state, &session, None, refused("Give both folders.")).await;
    };
    let valid = sqlx::query_scalar!(
        r#"SELECT is_relative_path($1) AND is_relative_path($2) AS "ok!""#,
        from,
        to
    )
    .fetch_one(&mut *tx)
    .await?;
    if !valid || from == to {
        drop(tx);
        let message = if from == to {
            "The two folders are the same."
        } else {
            "Give folders inside the file root, such as main-brand/old-series: no leading /, \
             and no . or .. parts."
        };
        return page(&state, &session, None, refused(message)).await;
    }
    if let Some(root) = root_path {
        let there = tokio::fs::metadata(std::path::Path::new(root).join(&to))
            .await
            .is_ok_and(|m| m.is_dir());
        if !there {
            drop(tx);
            return page(
                &state,
                &session,
                None,
                refused("Move the folder on the NAS first: the new folder isn't there yet."),
            )
            .await;
        }
    }
    let moved = match move_paths(&mut tx, &from, &to).await {
        Ok(moved) => moved,
        Err(err) => {
            drop(tx);
            let message = write::refusal_message(&err, |name| {
                name.ends_with("_unique").then_some(
                    "Something already uses a path in the new folder, so the move would make two \
                     things share one. Nothing was changed.",
                )
            })
            .ok_or(AppError::Database(err))?;
            return page(&state, &session, None, refused(&message)).await;
        }
    };
    tx.commit().await?;
    Ok(Redirect::to(&format!("{PATH}?moved={moved}")).into_response())
}

/// Rewrites every saved path at or inside `from` to start with `to`. Returns how many changed.
pub async fn move_paths(conn: &mut PgConnection, from: &str, to: &str) -> Result<u64, sqlx::Error> {
    let mut moved = 0;
    moved += sqlx::query!(
        "UPDATE calendars SET folder_path = $2 || substr(folder_path, length($1) + 1)
          WHERE folder_path = $1 OR starts_with(folder_path, $1 || '/')",
        from,
        to
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    moved += sqlx::query!(
        "UPDATE series SET folder_path = $2 || substr(folder_path, length($1) + 1)
          WHERE folder_path = $1 OR starts_with(folder_path, $1 || '/')",
        from,
        to
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    moved += sqlx::query!(
        "UPDATE videos
            SET folder_path = CASE WHEN folder_path = $1 OR starts_with(folder_path, $1 || '/')
                                   THEN $2 || substr(folder_path, length($1) + 1)
                                   ELSE folder_path END,
                project_path = CASE WHEN starts_with(project_path, $1 || '/')
                                    THEN $2 || substr(project_path, length($1) + 1)
                                    ELSE project_path END
          WHERE folder_path = $1 OR starts_with(folder_path, $1 || '/')
             OR starts_with(project_path, $1 || '/')",
        from,
        to
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    moved += sqlx::query!(
        "UPDATE appointments SET folder_path = $2 || substr(folder_path, length($1) + 1)
          WHERE folder_path = $1 OR starts_with(folder_path, $1 || '/')",
        from,
        to
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    moved += sqlx::query!(
        "UPDATE assets SET file_path = $2 || substr(file_path, length($1) + 1)
          WHERE starts_with(file_path, $1 || '/')",
        from,
        to
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    moved += sqlx::query!(
        "UPDATE found_files SET path = $2 || substr(path, length($1) + 1)
          WHERE starts_with(path, $1 || '/')",
        from,
        to
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    moved += sqlx::query!(
        "UPDATE found_file_folders SET folder = $2 || substr(folder, length($1) + 1)
          WHERE folder = $1 OR starts_with(folder, $1 || '/')",
        from,
        to
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    moved += sqlx::query!(
        "UPDATE talent SET folder_path = $2 || substr(folder_path, length($1) + 1)
          WHERE folder_path = $1 OR starts_with(folder_path, $1 || '/')",
        from,
        to
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    moved += sqlx::query!(
        "UPDATE locations SET folder_path = $2 || substr(folder_path, length($1) + 1)
          WHERE folder_path = $1 OR starts_with(folder_path, $1 || '/')",
        from,
        to
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    moved += sqlx::query!(
        "UPDATE paperwork_folders SET folder_path = $2 || substr(folder_path, length($1) + 1)
          WHERE folder_path = $1 OR starts_with(folder_path, $1 || '/')",
        from,
        to
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    moved += sqlx::query!(
        "UPDATE talent_releases SET file_path = $2 || substr(file_path, length($1) + 1)
          WHERE starts_with(file_path, $1 || '/')",
        from,
        to
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    moved += sqlx::query!(
        "UPDATE location_releases SET file_path = $2 || substr(file_path, length($1) + 1)
          WHERE starts_with(file_path, $1 || '/')",
        from,
        to
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    moved += sqlx::query!(
        "UPDATE clearances SET file_path = $2 || substr(file_path, length($1) + 1)
          WHERE starts_with(file_path, $1 || '/')",
        from,
        to
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    moved += sqlx::query!(
        "UPDATE paperwork_scans
            SET path = CASE WHEN starts_with(path, $1 || '/')
                            THEN $2 || substr(path, length($1) + 1) ELSE path END,
                filed_path = CASE WHEN starts_with(filed_path, $1 || '/')
                                  THEN $2 || substr(filed_path, length($1) + 1) ELSE filed_path END
          WHERE starts_with(path, $1 || '/') OR starts_with(filed_path, $1 || '/')",
        from,
        to
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    moved += sqlx::query!(
        "UPDATE equipment_models SET thumbnail_path = $2 || substr(thumbnail_path, length($1) + 1)
          WHERE starts_with(thumbnail_path, $1 || '/')",
        from,
        to
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    Ok(moved)
}

const SLATE_PATH: &str = "/admin/settings/slate-page";

#[derive(Deserialize)]
struct SlatePageForm {
    csrf_token: String,
    #[serde(default)]
    slate_page_url: String,
}

/// Where field-label-tools' slate and timecode page is hosted; empty for nowhere.
async fn save_slate_page(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Form(form): Form<SlatePageForm>,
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
    let typed = form.slate_page_url.trim();
    let url = (!typed.is_empty()).then_some(typed);
    let saved = sqlx::query!("UPDATE app_settings SET slate_page_url = $1", url)
        .execute(&mut *tx)
        .await;
    if let Err(err) = saved {
        drop(tx);
        let message = write::refusal_message(&err, |name| {
            (name == "app_settings_slate_page_url_ok").then_some(
                "Give the page's full address, starting with https:// (or http://), without \
                 anything after a ? or #.",
            )
        })
        .ok_or(AppError::Database(err))?;
        let shown = Shown {
            slate_page: Some(form.slate_page_url),
            slate_error: Some(message),
            ..Shown::default()
        };
        return page(&state, &session, None, shown).await;
    }
    tx.commit().await?;
    Ok(Redirect::to(&format!("{PATH}?saved=1")).into_response())
}

const GOOGLE_PATH: &str = "/admin/settings/google";
const GOOGLE_REFUSED: &str =
    "Give a whole number of minutes from 5 to 10080 (a week), or leave it \
                              empty to read Google only when someone presses the button.";

#[derive(Deserialize)]
struct GoogleForm {
    csrf_token: String,
    #[serde(default)]
    minutes: String,
}

/// How often the server reads Google's calendars; empty for only when asked.
async fn save_google(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Form(form): Form<GoogleForm>,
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
    let typed = form.minutes.trim();
    let minutes = (!typed.is_empty())
        .then(|| typed.parse::<i32>())
        .transpose();
    let saved = match minutes {
        Ok(minutes) => {
            let saved = sqlx::query!("UPDATE app_settings SET google_pull_minutes = $1", minutes)
                .execute(&mut *tx)
                .await;
            match saved {
                Ok(_) => true,
                Err(err) if write::refusal_message(&err, |_| None).is_some() => false,
                Err(err) => return Err(err.into()),
            }
        }
        Err(_) => false,
    };
    if !saved {
        drop(tx);
        let shown = Shown {
            google_minutes: Some(form.minutes),
            ..Shown::default()
        };
        return page(&state, &session, None, shown).await;
    }
    tx.commit().await?;
    Ok(Redirect::to(&format!("{PATH}?saved=1")).into_response())
}

const COMPANY_PATH: &str = "/admin/settings/company";

#[derive(Deserialize)]
struct CompanyForm {
    csrf_token: String,
    #[serde(default)]
    company_name: String,
    #[serde(default)]
    company_address: String,
}

/// The company's name and address, printed on release forms as the Producer; empty for a line
/// to write it on.
async fn save_company(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Form(form): Form<CompanyForm>,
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
    let tidy = |typed: &str| {
        let lines: Vec<&str> = typed
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        (!lines.is_empty()).then(|| lines.join("\n"))
    };
    let saved = sqlx::query!(
        "UPDATE app_settings SET company_name = $1, company_address = $2",
        tidy(&form.company_name),
        tidy(&form.company_address)
    )
    .execute(&mut *tx)
    .await;
    if let Err(err) = saved {
        drop(tx);
        let message = write::refusal_message(&err, |name| match name {
            "app_settings_company_name_ok" => Some("The company's name is at most 200 characters."),
            "app_settings_company_address_ok" => Some("The address is at most 500 characters."),
            _ => None,
        })
        .ok_or(AppError::Database(err))?;
        let shown = Shown {
            company: Some((form.company_name, form.company_address)),
            company_error: Some(message),
            ..Shown::default()
        };
        return page(&state, &session, None, shown).await;
    }
    tx.commit().await?;
    Ok(Redirect::to(&format!("{PATH}?saved=1")).into_response())
}
