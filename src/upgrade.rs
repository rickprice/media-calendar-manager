//! "Upgrade NAS folders" (Admin > Settings > Upgrade NAS folders, admins only): brings folders
//! and files made by older versions of the app up to the current ones (docs/nas-layout.md,
//! "Versions"). It first lists what it would do and changes nothing; an admin then presses
//! Upgrade.
//!
//! * A video folder in layout 1 (`<series>/E012_hope`) moves into its slot folder, layout 2
//!   (`<series>/E012/hope`): the folder is renamed on the NAS (the slot folder made if need be)
//!   and every saved path inside it follows (`move_paths`), in one audited transaction per
//!   video. A folder that isn't on the NAS yet only has its saved paths changed.
//! * A video's Kdenlive project made before starter-project version
//!   [`kdenlive::TEMPLATE_VERSION`] gets a rewritten copy in the video's own folder, every path
//!   relative to it (`kdenlive::relocate`), and the video points at the copy. The old file stays
//!   where it was, untouched.
//! * Every `media-calendar.toml` is brought up to date, with its new `layout`.
//!
//! Nothing is ever deleted or written over: a taken name gets the next `_v02`, and a folder whose
//! new place is already taken on the NAS is left, with the reason listed. Running it again
//! after it is done finds nothing to do.

use std::path::{Path, PathBuf};

use askama::Template;
use axum::{
    extract::State,
    response::{IntoResponse, Response},
    routing::get,
    Form, Router,
};
use serde::Deserialize;
use sqlx::{PgConnection, PgPool};
use tower_sessions::Session;
use uuid::Uuid;

use crate::{
    audit::{self, RequestMeta},
    auth::SignedIn,
    crud::write::{self, Need},
    csrf,
    error::{render, AppError},
    files, folder_files, AppState,
};

pub const PATH: &str = "/admin/settings/upgrade";

pub fn routes() -> Router<AppState> {
    Router::new().route(PATH, get(show).post(apply_post))
}

/// One thing the upgrade does for a video.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub video: Uuid,
    pub title: String,
    /// The folder's move, (from, to), below the file root, when it is in layout 1.
    pub folder: Option<(String, String)>,
    /// The project to rewrite (its saved path), when it is an older version.
    pub project: Option<String>,
    /// Why it can't be done, when it can't.
    pub problem: Option<String>,
}

/// Layout 1's `<series>/E012_hope` as layout 2's `<series>/E012/hope`. None for any other.
pub fn new_folder(folder: &str) -> Option<String> {
    if folder_files::video_layout(folder) != Some(1) {
        return None;
    }
    let (parent, name) = folder.rsplit_once('/')?;
    let (slot, rest) = name.split_once('_')?;
    Some(format!("{parent}/{slot}/{rest}"))
}

/// What the upgrade would do, video by video. Reads the NAS but changes nothing.
pub async fn plan(conn: &mut PgConnection, root: &str) -> Result<Vec<Step>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT v.pkid, v.working_title, v.folder_path, v.project_path
             FROM videos v
            WHERE v.folder_path IS NOT NULL OR v.project_path IS NOT NULL
            ORDER BY v.folder_path, v.pkid"#
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut steps = Vec::new();
    for r in rows {
        let folder = r
            .folder_path
            .as_deref()
            .and_then(|from| new_folder(from).map(|to| (from.to_string(), to)));
        let mut problem = None;
        if let Some((_, to)) = &folder {
            let taken = sqlx::query_scalar!(
                r#"SELECT EXISTS (SELECT 1 FROM videos WHERE folder_path = $1) AS "taken!""#,
                to
            )
            .fetch_one(&mut *conn)
            .await?;
            if taken {
                problem = Some(format!("another video already has the folder {to}"));
            } else if Path::new(root).join(to).exists() {
                problem = Some(format!("the NAS already has a folder {to}"));
            }
        }
        let project = match &r.project_path {
            Some(path) => {
                let full = Path::new(root).join(path);
                let text = tokio::fs::read_to_string(&full).await.ok();
                match text.as_deref().map(kdenlive::template_version) {
                    Some(Some(v)) if v < kdenlive::TEMPLATE_VERSION => Some(path.clone()),
                    _ => None,
                }
            }
            None => None,
        };
        if project.is_some() && r.folder_path.is_none() {
            problem = Some("the video has no folder for the new copy of its project".into());
        }
        if folder.is_some() || project.is_some() {
            steps.push(Step {
                video: r.pkid,
                title: r.working_title,
                folder,
                project,
                problem,
            });
        }
    }
    Ok(steps)
}

/// What became of one step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Done {
    pub title: String,
    pub said: String,
    pub ok: bool,
}

/// Does `steps` (from [`plan`]), each video in its own audited transaction as `actor`, then
/// brings every folder file up to date. A step with a problem is skipped.
pub async fn apply(
    pool: &PgPool,
    actor: Option<Uuid>,
    meta: &RequestMeta,
    root: &str,
    steps: &[Step],
) -> Result<Vec<Done>, AppError> {
    let mut done = Vec::new();
    for step in steps {
        let result = match &step.problem {
            Some(problem) => Err(format!("Left as it is: {problem}.")),
            None => upgrade_one(pool, actor, meta, root, step).await?,
        };
        done.push(match result {
            Ok(said) => Done {
                title: step.title.clone(),
                said,
                ok: true,
            },
            Err(said) => Done {
                title: step.title.clone(),
                said,
                ok: false,
            },
        });
    }
    let mut conn = pool.acquire().await?;
    folder_files::refresh_with(&mut conn, root, None).await?;
    Ok(done)
}

/// One video: the project read, the folder moved, the saved paths changed, the new project
/// written. Ok(Err) is why it stopped; whatever it did on the NAS is put back first.
async fn upgrade_one(
    pool: &PgPool,
    actor: Option<Uuid>,
    meta: &RequestMeta,
    root: &str,
    step: &Step,
) -> Result<Result<String, String>, AppError> {
    let root_path = Path::new(root);
    let mut tx = audit::begin(pool, actor, meta).await?;
    let current = sqlx::query!(
        r#"SELECT v.folder_path, v.project_path, s.folder_path AS series_folder
             FROM videos v JOIN series s ON s.pkid = v.series_id
            WHERE v.pkid = $1 FOR UPDATE OF v"#,
        step.video
    )
    .fetch_one(&mut *tx)
    .await?;
    // Read the old project before anything moves.
    let old_project = match &step.project {
        Some(path) if current.project_path.as_deref() == Some(path) => {
            let full = root_path.join(path);
            match tokio::fs::read_to_string(&full).await {
                Ok(text) => Some((path.clone(), full, text)),
                Err(e) => return Ok(Err(format!("Couldn't read {path}: {e}."))),
            }
        }
        _ => None,
    };
    let mut said = Vec::new();
    let mut renamed: Option<(PathBuf, PathBuf)> = None;
    let mut video_folder = current.folder_path.clone();
    if let Some((from, to)) = &step.folder {
        if current.folder_path.as_deref() != Some(from) {
            return Ok(Err(
                "Its folder changed since the list was made; look again.".into(),
            ));
        }
        let (old, new) = (root_path.join(from), root_path.join(to));
        if new.exists() {
            return Ok(Err(format!(
                "The NAS already has a folder {to}. Nothing moved."
            )));
        }
        if old.is_dir() {
            if let Some(slot) = new.parent() {
                if let Err(e) = tokio::fs::create_dir_all(slot).await {
                    return Ok(Err(format!("Couldn't make {}: {e}.", slot.display())));
                }
            }
            if let Err(e) = tokio::fs::rename(&old, &new).await {
                return Ok(Err(format!(
                    "The NAS refused to move {from}: {e}. Nothing moved."
                )));
            }
            renamed = Some((old, new));
        }
        if let Err(err) = crate::admin::settings::move_paths(&mut tx, from, to).await {
            put_back(&renamed).await;
            return Err(err.into());
        }
        said.push(format!("Folder moved to {to}."));
        video_folder = Some(to.clone());
    }
    if let (Some((old_path, old_full, text)), Some(folder)) = (old_project, &video_folder) {
        let new_dir = root_path.join(folder);
        let moves: Vec<(PathBuf, PathBuf)> = renamed.iter().cloned().collect();
        let rewritten = match kdenlive::relocate(&text, &old_full, &new_dir, &moves) {
            Ok(x) => x,
            Err(e) => {
                put_back(&renamed).await;
                return Ok(Err(format!(
                    "{old_path} couldn't be read as a project: {e}."
                )));
            }
        };
        let base = crate::planning::starter::project_base(current.series_folder.as_deref(), folder);
        let written = tokio::task::spawn_blocking({
            let new_dir = new_dir.clone();
            move || -> std::io::Result<String> {
                use std::io::Write;
                std::fs::create_dir_all(&new_dir)?;
                let (name, mut file) = crate::planning::starter::create_new(&new_dir, &base)?;
                file.write_all(rewritten.as_bytes())?;
                file.sync_all()?;
                Ok(name)
            }
        })
        .await
        .map_err(|_| AppError::Internal)?;
        let name = match written {
            Ok(name) => name,
            Err(e) => {
                put_back(&renamed).await;
                return Ok(Err(format!(
                    "Couldn't write the new project in {folder}: {e}."
                )));
            }
        };
        let new_path = format!("{folder}/{name}");
        if let Err(err) = sqlx::query!(
            "UPDATE videos SET project_path = $2 WHERE pkid = $1",
            step.video,
            new_path
        )
        .execute(&mut *tx)
        .await
        {
            put_back(&renamed).await;
            return Err(err.into());
        }
        said.push(format!(
            "Project rewritten with relative paths as {new_path}; the old one is still there."
        ));
    }
    if let Err(err) = tx.commit().await {
        put_back(&renamed).await;
        return Err(err.into());
    }
    Ok(Ok(said.join(" ")))
}

/// Undoes a folder rename after the database said no.
async fn put_back(renamed: &Option<(PathBuf, PathBuf)>) {
    if let Some((old, new)) = renamed {
        if let Err(e) = tokio::fs::rename(new, old).await {
            tracing::error!(
                "upgrade: couldn't move {} back to {}: {e}",
                new.display(),
                old.display()
            );
        }
    }
}

#[derive(Template)]
#[template(path = "admin/upgrade.html")]
struct UpgradePage {
    csrf_token: String,
    root: Option<String>,
    steps: Vec<Step>,
    done: Option<Vec<Done>>,
    layout: u32,
    template: u32,
    format: u32,
}

async fn page(
    state: &AppState,
    session: &Session,
    done: Option<Vec<Done>>,
) -> Result<Response, AppError> {
    let mut conn = state.pool.acquire().await?;
    let root = files::root(&mut conn).await?.map(|r| r.path);
    let steps = match &root {
        Some(root) => plan(&mut conn, root).await?,
        None => Vec::new(),
    };
    render(UpgradePage {
        csrf_token: csrf::token(session).await?,
        root,
        steps,
        done,
        layout: folder_files::LAYOUT,
        template: kdenlive::TEMPLATE_VERSION,
        format: folder_files::FORMAT,
    })
}

async fn show(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
) -> Result<Response, AppError> {
    signed_in.access.require_admin()?;
    page(&state, &session, None).await
}

#[derive(Deserialize)]
struct UpgradeForm {
    csrf_token: String,
}

async fn apply_post(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Form(form): Form<UpgradeForm>,
) -> Result<Response, AppError> {
    // Checks the token and admin; each video then gets its own transaction.
    let mut tx = write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        &form.csrf_token,
        Need::Admin,
    )
    .await?;
    let Some(root) = files::root(&mut tx).await?.map(|r| r.path) else {
        drop(tx);
        return page(&state, &session, Some(Vec::new())).await;
    };
    let steps = plan(&mut tx, &root).await?;
    drop(tx);
    let done = apply(&state.pool, Some(signed_in.user.pkid), &meta, &root, &steps).await?;
    Ok(page(&state, &session, Some(done)).await?.into_response())
}
