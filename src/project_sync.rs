//! Keeping the database in step with each video's Kdenlive project (docs/nas-layout.md,
//! "Kdenlive projects stay in step"). Editors work in Kdenlive, so the project is the truth
//! about which files a video uses; the database follows it.
//!
//! A sync reads the files on the project's timeline (`kdenlive::used_files`, so a file only in
//! the bin doesn't count) and then, for the video:
//!
//! * a file below the file root becomes a use of the calendar's asset with that path. When no
//!   asset has it yet, one is added, its kind from the folder rules (Admin > File folders) or
//!   Other, and a Found files entry for the same path counts as added.
//! * a use the project added and no longer has is ended (archived). A use a person added stays:
//!   a thumbnail or captions never appear on a timeline. A use through a segment counts as
//!   recorded already.
//! * a file outside the file root can't be an asset. It is listed as a warning on the video and
//!   on the Problems report until the project stops using it.
//! * a project that can't be read (gone, or not a Kdenlive project) is a warning too, and its
//!   last good uses stay as they were.
//!
//! The scan runs every hour with the found-files scan, as the server, and on demand from the
//! video page ("Sync from Kdenlive", which needs Assets insert on the video's calendar). It
//! writes only what changed, so an unchanged project leaves nothing in the audit log.

use std::{
    collections::HashSet,
    path::{Path as FsPath, PathBuf},
};

use axum::{
    extract::{Path, State},
    response::{IntoResponse, Redirect, Response},
    Form,
};
use serde::Deserialize;
use sqlx::{PgConnection, PgPool};
use tower_sessions::Session;
use uuid::Uuid;

use crate::{
    access::{Permission, Screen},
    audit::{self, RequestMeta},
    auth::SignedIn,
    crud::ListResource as _,
    crud::{
        self,
        write::{self, Need},
    },
    csrf,
    error::AppError,
    files,
    found_files::{self, Rule},
    planning::{assets, database_error, videos::Videos},
    AppState,
};

/// The files a project uses, sorted by where they are.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sorted {
    /// Paths below the file root.
    pub inside: Vec<String>,
    /// Full paths anywhere else.
    pub outside: Vec<String>,
}

/// Sorts full paths by whether they are below `root`. A path below the root that the database
/// couldn't hold as a relative path (a backslash, a control character, spaces at either end) is
/// outside too: no asset can point at it.
pub fn sort(root: &str, files: &[PathBuf]) -> Sorted {
    let prefix = if root == "/" {
        "/".to_string()
    } else {
        format!("{root}/")
    };
    let mut sorted = Sorted::default();
    for file in files {
        let full = file.to_string_lossy().into_owned();
        match full.strip_prefix(&prefix) {
            Some(rel) if storable(rel) => sorted.inside.push(rel.to_string()),
            _ => sorted.outside.push(full),
        }
    }
    sorted
}

/// `is_relative_path` in the database.
fn storable(rel: &str) -> bool {
    !rel.is_empty()
        && rel.chars().count() <= 1000
        && !rel.chars().any(|c| c == '\\' || c.is_control())
        && rel.trim() == rel
        && rel
            .split('/')
            .all(|p| !p.is_empty() && p != "." && p != "..")
}

/// What one video's sync did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Synced {
    /// Uses recorded.
    pub added: usize,
    /// Uses the project dropped, now ended.
    pub ended: usize,
    /// Of those added, files that had no asset yet.
    pub new_assets: usize,
    /// Files outside the file root it still uses.
    pub outside: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// No file root, or the video has no project (or is archived).
    NoProject,
    Synced(Synced),
    /// Why the project couldn't be read. Recorded on the video.
    Unreadable(String),
}

/// Reads the project at `full`. Blocking.
fn read_project(full: &FsPath) -> Result<Vec<PathBuf>, String> {
    let xml = std::fs::read_to_string(full)
        .map_err(|e| format!("Couldn't read the Kdenlive project: {e}"))?;
    kdenlive::used_files(&xml, full).map_err(|e| format!("Couldn't read the Kdenlive project: {e}"))
}

/// Syncs one video from its project, as `actor` (None: the server).
pub async fn sync_video(
    pool: &PgPool,
    actor: Option<Uuid>,
    meta: &RequestMeta,
    video_id: Uuid,
) -> Result<Outcome, AppError> {
    let mut conn = pool.acquire().await?;
    let Some(root) = files::root(&mut conn).await? else {
        return Ok(Outcome::NoProject);
    };
    let Some(project) = sqlx::query_scalar!(
        "SELECT project_path FROM videos WHERE pkid = $1 AND archived_at IS NULL",
        video_id
    )
    .fetch_optional(&mut *conn)
    .await?
    .flatten() else {
        return Ok(Outcome::NoProject);
    };
    drop(conn);

    let full = PathBuf::from(&root.path).join(&project);
    let read = tokio::task::spawn_blocking(move || read_project(&full))
        .await
        .map_err(|_| AppError::Internal)?;

    let mut tx = audit::begin(pool, actor, meta).await?;
    // Holds the video while it syncs, so two syncs of it can't cross. Gone, archived or given
    // another project since: leave it for the next sync.
    let Some(calendar_id) = sqlx::query_scalar!(
        "SELECT calendar_id FROM videos
          WHERE pkid = $1 AND archived_at IS NULL AND project_path = $2 FOR UPDATE",
        video_id,
        project
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(Outcome::NoProject);
    };
    let outcome = match read {
        Err(problem) => {
            sqlx::query!(
                "UPDATE videos SET project_problem = $2, project_problem_at = now()
                  WHERE pkid = $1 AND project_problem IS DISTINCT FROM $2",
                video_id,
                problem
            )
            .execute(&mut *tx)
            .await?;
            Outcome::Unreadable(problem)
        }
        Ok(files) => {
            let sorted = sort(&root.path, &files);
            let synced = apply(&mut tx, video_id, calendar_id, &sorted).await?;
            sqlx::query!(
                "UPDATE videos SET project_problem = NULL, project_problem_at = NULL
                  WHERE pkid = $1 AND project_problem IS NOT NULL",
                video_id
            )
            .execute(&mut *tx)
            .await?;
            Outcome::Synced(synced)
        }
    };
    tx.commit().await?;
    Ok(outcome)
}

/// Brings the video's uses and warnings in line with `sorted`.
pub async fn apply(
    conn: &mut PgConnection,
    video_id: Uuid,
    calendar_id: Uuid,
    sorted: &Sorted,
) -> Result<Synced, AppError> {
    let mut synced = Synced::default();
    let mut rules: Option<Vec<Rule>> = None;

    // The asset for each file below the root, adding the ones that have none.
    let mut used: Vec<Uuid> = Vec::with_capacity(sorted.inside.len());
    for path in &sorted.inside {
        let found = sqlx::query_scalar!(
            "SELECT pkid FROM assets
              WHERE calendar_id = $1 AND file_path = $2 AND archived_at IS NULL
              ORDER BY created_at LIMIT 1",
            calendar_id,
            path
        )
        .fetch_optional(&mut *conn)
        .await?;
        let asset = match found {
            Some(asset) => asset,
            None => {
                if rules.is_none() {
                    rules = Some(found_files::load_rules(&mut *conn).await?);
                }
                let dirs: Vec<&str> = path
                    .rsplit_once('/')
                    .map_or(Vec::new(), |(d, _)| d.split('/').collect());
                let kind_id = found_files::rule_for(rules.as_deref().unwrap_or(&[]), &dirs)
                    .and_then(|r| r.kind_id);
                synced.new_assets += 1;
                add_asset(&mut *conn, calendar_id, path, kind_id).await?
            }
        };
        if !used.contains(&asset) {
            used.push(asset);
        }
    }

    // Record the uses that aren't yet, by the video or one of its segments.
    let recorded: HashSet<Uuid> = sqlx::query_scalar!(
        r#"SELECT asset_id AS "asset_id!" FROM video_assets
            WHERE video_id = $1 AND archived_at IS NULL
           UNION
           SELECT sa.asset_id FROM segment_assets sa
             JOIN segments g ON g.pkid = sa.segment_id AND g.archived_at IS NULL
            WHERE g.video_id = $1 AND sa.archived_at IS NULL"#,
        video_id
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .collect();
    let new: Vec<Uuid> = used
        .iter()
        .copied()
        .filter(|a| !recorded.contains(a))
        .collect();
    if !new.is_empty() {
        synced.added = sqlx::query!(
            "INSERT INTO video_assets (calendar_id, video_id, asset_id, from_project)
             SELECT $1, $2, a, TRUE FROM unnest($3::uuid[]) a",
            calendar_id,
            video_id,
            &new
        )
        .execute(&mut *conn)
        .await?
        .rows_affected() as usize;
    }

    // End the uses the project added and no longer has.
    synced.ended = sqlx::query!(
        "UPDATE video_assets SET archived_at = now()
          WHERE video_id = $1 AND from_project AND archived_at IS NULL
            AND asset_id <> ALL($2::uuid[])",
        video_id,
        &used
    )
    .execute(&mut *conn)
    .await?
    .rows_affected() as usize;

    // Files outside the root: a warning each while the project uses them.
    sqlx::query!(
        "INSERT INTO project_outside_files (calendar_id, video_id, path)
         SELECT $1, $2, p FROM unnest($3::text[]) p
          WHERE NOT EXISTS (SELECT 1 FROM project_outside_files o
                             WHERE o.video_id = $2 AND o.path = p AND o.archived_at IS NULL)",
        calendar_id,
        video_id,
        &sorted.outside
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "UPDATE project_outside_files SET archived_at = now()
          WHERE video_id = $1 AND archived_at IS NULL AND path <> ALL($2::text[])",
        video_id,
        &sorted.outside
    )
    .execute(&mut *conn)
    .await?;
    synced.outside = sorted.outside.len();
    Ok(synced)
}

/// A new asset for a file the project uses: named after the file, its kind from the folder
/// rules or Other. A Found files entry for the same file counts as added.
async fn add_asset(
    conn: &mut PgConnection,
    calendar_id: Uuid,
    path: &str,
    kind_id: Option<Uuid>,
) -> Result<Uuid, AppError> {
    let kind_id = match kind_id {
        Some(kind) => kind,
        None => {
            sqlx::query_scalar!("SELECT pkid FROM asset_kinds WHERE code = 'other'")
                .fetch_one(&mut *conn)
                .await?
        }
    };
    let at = workflow::start(&mut *conn, &assets::KIND, None, None)
        .await
        .map_err(database_error)?;
    let asset = sqlx::query_scalar!(
        "INSERT INTO assets (calendar_id, kind_id, name, workflow_id, state_id, file_path)
         VALUES ($1, $2, $3, $4, $5, $6) RETURNING pkid",
        calendar_id,
        kind_id,
        found_files::name_of(path),
        at.workflow_id,
        at.state_id,
        path,
    )
    .fetch_one(&mut *conn)
    .await?;
    sqlx::query!(
        "UPDATE found_files SET asset_id = $3, kind_id = $4, ignored_at = NULL
          WHERE path = $1 AND calendar_id = $2 AND asset_id IS NULL",
        path,
        calendar_id,
        asset,
        kind_id
    )
    .execute(&mut *conn)
    .await?;
    Ok(asset)
}

/// Syncs every live video that has a project, as the server. A video that fails is logged and
/// the rest go on.
pub async fn sync_all(pool: &PgPool, meta: &RequestMeta) -> Result<usize, AppError> {
    let videos = sqlx::query_scalar!(
        "SELECT pkid FROM videos WHERE archived_at IS NULL AND project_path IS NOT NULL"
    )
    .fetch_all(pool)
    .await?;
    let mut synced = 0;
    for video in videos {
        match sync_video(pool, None, meta, video).await {
            Ok(Outcome::Synced(_)) => synced += 1,
            Ok(_) => {}
            Err(err) => tracing::warn!(%video, "Kdenlive project sync failed: {err:?}"),
        }
    }
    Ok(synced)
}

#[derive(Debug, Deserialize)]
pub struct SyncForm {
    pub csrf_token: String,
}

/// "Sync from Kdenlive" on the video page. Needs Assets insert on the video's calendar.
pub async fn sync_now(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    Form(form): Form<SyncForm>,
) -> Result<Response, AppError> {
    let scope = crud::stored_scope::<Videos>(&state.pool, id).await?;
    csrf::verify(&session, &form.csrf_token).await?;
    if !write::allowed(
        &signed_in.access,
        Need::Screen(Screen::Assets, Permission::Insert, scope),
    ) {
        return Err(AppError::Forbidden);
    }
    let notice = match sync_video(&state.pool, Some(signed_in.user.pkid), &meta, id).await? {
        Outcome::NoProject => "project_missing",
        Outcome::Synced(_) => "project_synced",
        Outcome::Unreadable(_) => "project_unreadable",
    };
    Ok(Redirect::to(&format!("{}/{id}?notice={notice}", Videos::PATH)).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(list: &[&str]) -> Vec<PathBuf> {
        list.iter().map(PathBuf::from).collect()
    }

    #[test]
    fn sorts_files_by_the_root() {
        let sorted = sort(
            "/mnt/nas/mcm",
            &paths(&[
                "/mnt/nas/mcm/brand/show/E01/media/a.mov",
                "/mnt/nas/mcm-old/a.mov",
                "/home/ed/Downloads/x.mov",
                "/mnt/nas/mcm/brand/odd\\name.mov",
            ]),
        );
        assert_eq!(sorted.inside, vec!["brand/show/E01/media/a.mov"]);
        assert_eq!(
            sorted.outside,
            vec![
                "/mnt/nas/mcm-old/a.mov",
                "/home/ed/Downloads/x.mov",
                "/mnt/nas/mcm/brand/odd\\name.mov"
            ]
        );
    }

    #[test]
    fn everything_is_inside_a_root_of_slash() {
        let sorted = sort("/", &paths(&["/a/b.mov"]));
        assert_eq!(sorted.inside, vec!["a/b.mov"]);
        assert!(sorted.outside.is_empty());
    }
}
