//! Found files (docs/nas-layout.md, "Finding new files"): the scanner walks each calendar's
//! folder on the NAS and lists every file no asset has yet, guessing its video from the folder
//! it is in and its asset kind from the nearest folder rule (`found_file_folders`). A person
//! then adds it as a new asset, matches it to a planned asset still waiting for its file, or
//! ignores it; several at once from the list. Folders an admin marks "add by themselves" skip
//! that step, and the audit log names nobody for those: the scanner did it.
//!
//! Access: the Found files screen on the file's calendar, view to see and modify to act. Adding
//! also needs Assets insert there, and matching Assets modify, so this page never lets anyone do
//! more to assets than their role already allows. The scanner reads the NAS and never changes
//! it.

use std::{
    collections::HashMap,
    path::{Path as FsPath, PathBuf},
    time::Duration,
};

use askama::Template;
use axum::{
    extract::{Path, Query, Request, State},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
    Form, Router,
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use sqlx::{PgConnection, PgPool};
use tower_sessions::Session;
use uuid::Uuid;

use crate::{
    access::{Access, Calendars, Permission, Scope, Screen},
    audit::{self, RequestMeta},
    auth::SignedIn,
    crud::write::{self, Need},
    csrf,
    error::{render, AppError},
    files,
    planning::{assets, database_error},
    AppState,
};

pub const PATH: &str = "/found-files";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(PATH, get(list))
        .route(&format!("{PATH}/scan"), post(scan_now))
        .route(&format!("{PATH}/bulk"), post(bulk))
        .route(&format!("{PATH}/{{id}}"), get(show))
        .route(&format!("{PATH}/{{id}}/file"), get(file))
        .route(&format!("{PATH}/{{id}}/add"), post(add_one))
        .route(&format!("{PATH}/{{id}}/match"), post(match_one))
        .route(&format!("{PATH}/{{id}}/ignore"), post(ignore_one))
        .route(&format!("{PATH}/{{id}}/file-into-shoot"), post(file_one))
        .route(
            &format!("{PATH}/{{id}}/file-paperwork"),
            post(file_paperwork),
        )
        .route(&format!("{PATH}/upload"), post(upload))
}

// ===== Folder rules =====

/// One live row of `found_file_folders`, split into folder names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub folder: Vec<String>,
    /// None: files here are not assets, and the scanner doesn't look inside.
    pub kind_id: Option<Uuid>,
    pub auto_add: bool,
}

impl Rule {
    pub fn new(folder: &str, kind_id: Option<Uuid>, auto_add: bool) -> Self {
        Self {
            folder: folder.split('/').map(str::to_string).collect(),
            kind_id,
            auto_add,
        }
    }
}

/// The rule for a file in the folders `dirs` (root first): the one whose folder names end
/// nearest the file, the longer one when two end at the same place. None when no rule matches.
pub fn rule_for<'a>(rules: &'a [Rule], dirs: &[&str]) -> Option<&'a Rule> {
    let mut best: Option<(usize, usize, &Rule)> = None;
    for rule in rules {
        let n = rule.folder.len();
        if n == 0 || n > dirs.len() {
            continue;
        }
        let end = (n..=dirs.len()).rev().find(|&end| {
            dirs[end - n..end]
                .iter()
                .zip(&rule.folder)
                .all(|(a, b)| a == b)
        });
        if let Some(end) = end {
            if best.is_none_or(|(e, l, _)| (end, n) > (e, l)) {
                best = Some((end, n, rule));
            }
        }
    }
    best.map(|(.., rule)| rule)
}

pub async fn load_rules(conn: &mut PgConnection) -> Result<Vec<Rule>, sqlx::Error> {
    Ok(sqlx::query!(
        "SELECT folder, kind_id, auto_add FROM found_file_folders WHERE archived_at IS NULL"
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|r| Rule::new(&r.folder, r.kind_id, r.auto_add))
    .collect())
}

// ===== The scanner =====

/// A file seen on the NAS, with its path below the file root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    pub path: String,
    pub size: i64,
    pub modified: DateTime<Utc>,
    pub kind_id: Option<Uuid>,
    pub auto_add: bool,
}

/// A path the database will take (`is_relative_path`): no backslashes or control characters,
/// no spaces at either end, and not too long.
fn storable(path: &str) -> bool {
    path.chars().count() <= 1000
        && !path.chars().any(|c| c == '\\' || c.is_control())
        && path.trim_matches(' ') == path
}

/// Every file below `root/<start>`, by its path below `root`. Hidden files and folders, links,
/// `paperwork/` (names of people in releases) and folders whose rule has no kind (`project/`,
/// `exports/`…) are skipped, along with everything inside them. So are Kdenlive projects
/// (`.kdenlive`, which sit in video folders) and the app's own `media-calendar.toml`
/// folder files. Blocking: run it off the async threads.
pub fn walk(root: &FsPath, start: &str, rules: &[Rule]) -> Vec<Seen> {
    let mut seen = Vec::new();
    let mut folders = vec![start.to_string()];
    while let Some(folder) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(root.join(&folder)) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue; // not UTF-8: the database couldn't hold its path
            };
            if name.starts_with('.') {
                continue;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_file()
                && (name == crate::folder_files::NAME || name.to_lowercase().ends_with(".kdenlive"))
            {
                continue;
            }
            let path = format!("{folder}/{name}");
            if kind.is_dir() {
                let dirs: Vec<&str> = path.split('/').collect();
                let skipped = name == "paperwork"
                    || rule_for(rules, &dirs).is_some_and(|rule| rule.kind_id.is_none());
                if !skipped {
                    folders.push(path);
                }
            } else if kind.is_file() && storable(&path) {
                let Ok(meta) = entry.metadata() else {
                    continue;
                };
                let dirs: Vec<&str> = folder.split('/').collect();
                let rule = rule_for(rules, &dirs);
                seen.push(Seen {
                    path,
                    size: i64::try_from(meta.len()).unwrap_or(i64::MAX),
                    modified: meta
                        .modified()
                        .map(DateTime::<Utc>::from)
                        .unwrap_or_else(|_| Utc::now()),
                    kind_id: rule.and_then(|r| r.kind_id),
                    auto_add: rule.is_some_and(|r| r.auto_add),
                });
            }
        }
    }
    seen
}

/// What one scan did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Scanned {
    /// New finds listed for a person.
    pub found: usize,
    /// New finds in folders that add by themselves, now assets.
    pub added: usize,
    /// What reading the paperwork inbox did.
    pub paperwork: crate::paperwork::Inbox,
}

/// Walks every live calendar's folder and lists the files no asset or earlier find has yet,
/// then reads and files the paperwork inbox (`paperwork::file_inbox`), both before it returns;
/// reading the new finds' slates follows in the background (video is slow). None when there is
/// no file root. Everything it writes is recorded as the server's.
pub async fn scan(pool: &PgPool, meta: &RequestMeta) -> Result<Option<Scanned>, AppError> {
    let mut conn = pool.acquire().await?;
    let Some(root) = files::root(&mut conn).await? else {
        return Ok(None);
    };
    let rules = load_rules(&mut conn).await?;
    let starts: Vec<String> = sqlx::query_scalar!(
        r#"SELECT folder_path AS "folder_path!" FROM calendars
            WHERE archived_at IS NULL AND folder_path IS NOT NULL"#
    )
    .fetch_all(&mut *conn)
    .await?;
    drop(conn);

    let root_path = PathBuf::from(&root.path);
    let seen = tokio::task::spawn_blocking(move || {
        starts
            .iter()
            .flat_map(|start| walk(&root_path, start, &rules))
            .collect::<Vec<_>>()
    })
    .await
    .map_err(|_| AppError::Internal)?;

    let mut done = Scanned::default();
    let mut tx = audit::begin(pool, None, meta).await?;
    for chunk in seen.chunks(1000) {
        let paths: Vec<String> = chunk.iter().map(|s| s.path.clone()).collect();
        let sizes: Vec<i64> = chunk.iter().map(|s| s.size).collect();
        let times: Vec<DateTime<Utc>> = chunk.iter().map(|s| s.modified).collect();
        let kinds: Vec<Option<Uuid>> = chunk.iter().map(|s| s.kind_id).collect();
        let autos: Vec<bool> = chunk.iter().map(|s| s.auto_add).collect();
        // The calendar and video whose folders hold the file, the deepest of each.
        let new = sqlx::query!(
            r#"INSERT INTO found_files (calendar_id, path, size_bytes, modified_at, video_id, kind_id)
               SELECT c.pkid, f.path, f.size, f.modified, v.pkid, f.kind_id
                 FROM unnest($1::text[], $2::bigint[], $3::timestamptz[], $4::uuid[])
                      AS f (path, size, modified, kind_id)
                 CROSS JOIN LATERAL (
                       SELECT pkid FROM calendars
                        WHERE archived_at IS NULL AND folder_path IS NOT NULL
                          AND starts_with(f.path, folder_path || '/')
                        ORDER BY length(folder_path) DESC LIMIT 1) c
                 LEFT JOIN LATERAL (
                       SELECT pkid FROM videos
                        WHERE calendar_id = c.pkid AND archived_at IS NULL
                          AND folder_path IS NOT NULL AND starts_with(f.path, folder_path || '/')
                        ORDER BY length(folder_path) DESC LIMIT 1) v ON TRUE
                WHERE NOT EXISTS (SELECT 1 FROM assets a WHERE a.file_path = f.path)
               ON CONFLICT (path) DO NOTHING
               RETURNING pkid, path, kind_id, video_id"#,
            &paths,
            &sizes,
            &times,
            &kinds as &[Option<Uuid>],
        )
        .fetch_all(&mut *tx)
        .await?;
        done.found += new.len();
        let auto: HashMap<&str, bool> = chunk
            .iter()
            .zip(&autos)
            .map(|(s, a)| (s.path.as_str(), *a))
            .collect();
        for row in new {
            let (Some(kind_id), true) = (row.kind_id, auto.get(row.path.as_str()) == Some(&true))
            else {
                continue;
            };
            if add_asset(
                &mut tx,
                row.pkid,
                kind_id,
                &name_of(&row.path),
                row.video_id,
            )
            .await?
            .is_some()
            {
                done.added += 1;
                done.found -= 1;
            }
        }
    }
    tx.commit().await?;
    // Read the new finds' slates, off this request: video can take a while.
    crate::slates::read_soon(pool.clone());
    // And file the scanned paperwork that has arrived, now, so the page can say what it did.
    done.paperwork = crate::paperwork::file_inbox(pool, meta)
        .await?
        .unwrap_or_default();
    Ok(Some(done))
}

/// Syncs every video's Kdenlive project (`project_sync`), makes missing standard folders
/// (`standard_folders`), scans, and then brings every
/// folder's `media-calendar.toml` up to date (`folder_files`), every hour while the server
/// runs, the first a minute after it starts. A failed scan
/// is logged and the next one tries again.
pub fn scan_every_hour(pool: PgPool) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(60)).await;
        let mut every = tokio::time::interval(Duration::from_secs(3600));
        loop {
            every.tick().await;
            // Projects first: a file a project uses becomes its asset, not a find.
            match crate::project_sync::sync_all(&pool, &RequestMeta::server("project sync")).await {
                Ok(synced) => tracing::info!(synced, "Kdenlive project sync"),
                Err(err) => tracing::warn!("Kdenlive project sync failed: {err:?}"),
            }
            // The standard folders, so a new calendar has its inbox before anyone looks.
            match crate::standard_folders::make_missing(&pool, true).await {
                Ok(Some(done)) if !done.made.is_empty() || !done.failed.is_empty() => {
                    tracing::info!(
                        made = done.made.len(),
                        failed = done.failed.len(),
                        "standard folders"
                    )
                }
                Ok(_) => {}
                Err(err) => tracing::warn!("making the standard folders failed: {err:?}"),
            }
            match scan(&pool, &RequestMeta::server("file scanner")).await {
                Ok(Some(done)) => tracing::info!(
                    found = done.found,
                    added = done.added,
                    paperwork_filed = done.paperwork.filed,
                    paperwork_left = done.paperwork.left,
                    "file scan"
                ),
                Ok(None) => {}
                Err(err) => tracing::warn!("file scan failed: {err:?}"),
            }
            // Last, so folders the scan or an upload made are described too.
            match crate::folder_files::refresh(&pool, None).await {
                Ok(done) => tracing::info!(
                    written = done.written,
                    skipped = done.skipped,
                    "folder files"
                ),
                Err(err) => tracing::warn!("folder files failed: {err:?}"),
            }
        }
    });
}

/// An asset's name from its file: the name without its extension.
pub fn name_of(path: &str) -> String {
    let file = path.rsplit('/').next().unwrap_or(path);
    match FsPath::new(file).file_stem().and_then(|s| s.to_str()) {
        Some(stem) if !stem.trim().is_empty() => stem.trim().to_string(),
        _ => file.to_string(),
    }
}

/// Makes the find an asset with its file, used by `video_id` when given. None when the find
/// was already added, matched or ignored.
pub async fn add_asset(
    conn: &mut PgConnection,
    found_id: Uuid,
    kind_id: Uuid,
    name: &str,
    video_id: Option<Uuid>,
) -> Result<Option<Uuid>, sqlx::Error> {
    let Some(found) = sqlx::query!(
        "SELECT calendar_id, path FROM found_files
          WHERE pkid = $1 AND asset_id IS NULL AND ignored_at IS NULL FOR UPDATE",
        found_id
    )
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(None);
    };
    let at = workflow::start(&mut *conn, &assets::KIND, None, None)
        .await
        .map_err(database_error)?;
    // The shoot its slate names, when that shoot is on the same calendar.
    let asset = sqlx::query_scalar!(
        "INSERT INTO assets (calendar_id, kind_id, name, workflow_id, state_id, file_path,
                             appointment_id, camera_id)
         VALUES ($1, $2, $3, $4, $5, $6,
                 (SELECT a.pkid FROM found_file_shoots s
                    JOIN appointments a ON a.pkid = s.appointment_id
                   WHERE s.found_file_id = $7 AND a.calendar_id = $1 AND a.archived_at IS NULL),
                 (SELECT camera_id FROM found_file_camera_matches WHERE found_file_id = $7))
         RETURNING pkid",
        found.calendar_id,
        kind_id,
        name,
        at.workflow_id,
        at.state_id,
        found.path,
        found_id,
    )
    .fetch_one(&mut *conn)
    .await?;
    if let Some(video_id) = video_id {
        sqlx::query!(
            "INSERT INTO video_assets (calendar_id, video_id, asset_id) VALUES ($1, $2, $3)",
            found.calendar_id,
            video_id,
            asset
        )
        .execute(&mut *conn)
        .await?;
    }
    sqlx::query!(
        "UPDATE found_files SET asset_id = $2, kind_id = $3, video_id = $4 WHERE pkid = $1",
        found_id,
        asset,
        kind_id,
        video_id
    )
    .execute(&mut *conn)
    .await?;
    Ok(Some(asset))
}

// ===== Pages =====

fn may_open(access: &Access) -> bool {
    !access
        .calendars(Screen::FoundFiles, Permission::View)
        .is_empty()
}

/// Who may press "Look for new files": anyone who can act on some calendar's finds, or an admin.
fn may_scan(access: &Access) -> bool {
    access.is_admin()
        || !access
            .calendars(Screen::FoundFiles, Permission::Modify)
            .is_empty()
}

fn calendar_filter(calendars: Calendars) -> (bool, Vec<Uuid>) {
    match calendars {
        Calendars::All => (true, Vec::new()),
        Calendars::Only(ids) => (false, ids),
    }
}

fn size_text(bytes: i64) -> String {
    const UNITS: [&str; 5] = ["bytes", "KB", "MB", "GB", "TB"];
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1000.0 && unit < UNITS.len() - 1 {
        size /= 1000.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} bytes")
    } else {
        format!("{size:.1} {}", UNITS[unit])
    }
}

struct ListRow {
    id: Uuid,
    path: String,
    /// The shoot its slate names, and whether it only follows a slate before it.
    shoot: Option<(String, bool)>,
    /// The piece of gear that made it.
    camera: Option<String>,
    /// "Signed talent release, form 12" when its label is the app's paperwork.
    paperwork: Option<String>,
    calendar: String,
    video: Option<String>,
    kind: Option<String>,
    size: String,
    modified: String,
}

struct KindChoice {
    id: Uuid,
    label: String,
}

#[derive(Template)]
#[template(path = "found_files/list.html")]
struct ListPage {
    csrf_token: String,
    rows: Vec<ListRow>,
    /// Calendars whose inbox the person may upload into.
    upload_to: Vec<UploadChoice>,
    kinds: Vec<KindChoice>,
    can_scan: bool,
    /// Every file found so far on calendars the viewer sees, and how many still wait.
    totals: (i64, i64),
    notice: Option<String>,
    error: Option<String>,
}

#[derive(Deserialize, Default)]
struct ListQuery {
    found: Option<usize>,
    added: Option<usize>,
    ignored: Option<usize>,
    filed: Option<usize>,
    /// What the look did in the paperwork inbox.
    paper_filed: Option<usize>,
    paper_left: Option<usize>,
    paper_waiting: Option<usize>,
    uploaded: Option<usize>,
    error: Option<String>,
}

const NONE_TO_FILE: &str = "None of the ticked files can be moved by its slate: only files in an \
    inbox folder whose slate names a shoot with a folder on the NAS can.";

const NO_ROOT: &str = "There is no file root yet: an admin sets it under Admin > Settings.";

async fn list(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    Query(query): Query<ListQuery>,
) -> Result<Response, AppError> {
    if !may_open(&signed_in.access) {
        return Err(AppError::Forbidden);
    }
    let notice = match (query.found, query.added, query.ignored) {
        (Some(found), added, _) => Some(format!(
            "{} {}",
            match added.unwrap_or(0) {
                0 => format!("Looked for new files: {found} new."),
                added => format!(
                    "Looked for new files: {found} new to check, and {added} added by \
                     themselves from folders set to do that."
                ),
            },
            crate::paperwork::inbox_text(
                query.paper_filed.unwrap_or(0),
                query.paper_left.unwrap_or(0),
                query.paper_waiting.unwrap_or(0)
            )
        )),
        (None, Some(added), _) => Some(format!("Added {added} as new assets.")),
        (None, None, Some(ignored)) => Some(format!("Ignored {ignored}.")),
        _ if query.uploaded.is_some() => Some(format!(
            "Uploaded {} into the inbox. They are listed below; slates and release forms in \
             them are read in the background.",
            query.uploaded.unwrap_or(0)
        )),
        _ if query.filed.is_some() => Some(format!(
            "Moved {} into their shoots' folders.",
            query.filed.unwrap_or(0)
        )),
        _ => None,
    };
    let error = match query.error.as_deref() {
        Some("no_root") => Some(NO_ROOT.to_string()),
        Some("none_ticked") => Some("Tick at least one file first.".to_string()),
        Some("none_to_file") => Some(NONE_TO_FILE.to_string()),
        Some("no_kind") => Some(
            "Some ticked files have no kind guessed. Pick a kind for them under \"Kind\", \
             or add them one at a time."
                .to_string(),
        ),
        _ => None,
    };
    render_list(&state, &signed_in, &session, notice, error).await
}

async fn render_list(
    state: &AppState,
    signed_in: &SignedIn,
    session: &Session,
    notice: Option<String>,
    error: Option<String>,
) -> Result<Response, AppError> {
    let (all, ids) = calendar_filter(
        signed_in
            .access
            .calendars(Screen::FoundFiles, Permission::View),
    );
    let mut conn = state.pool.acquire().await?;
    let rows = sqlx::query!(
        r#"SELECT f.pkid, f.path, c.name AS calendar, v.working_title AS "video?",
                  k.label AS "kind?", f.size_bytes, ap.name AS "shoot?", s.follows AS "follows?",
                  cmo.name || ' #' || ci.asset_tag AS "camera?",
                  sl.label->'extra'->>'paperwork' AS "paperwork_kind?",
                  sl.label->>'id' AS "paperwork_number?",
                  to_char(f.modified_at AT TIME ZONE $3, 'YYYY-MM-DD HH24:MI') AS "modified!"
             FROM found_files f
             LEFT JOIN found_file_slates sl ON sl.found_file_id = f.pkid
             JOIN calendars c ON c.pkid = f.calendar_id AND c.archived_at IS NULL
             LEFT JOIN videos v ON v.pkid = f.video_id
             LEFT JOIN asset_kinds k ON k.pkid = f.kind_id
             LEFT JOIN found_file_shoots s ON s.found_file_id = f.pkid
             LEFT JOIN appointments ap ON ap.pkid = s.appointment_id
             LEFT JOIN found_file_camera_matches cm ON cm.found_file_id = f.pkid
             LEFT JOIN equipment_items ci ON ci.pkid = cm.camera_id
             LEFT JOIN equipment_models cmo ON cmo.pkid = ci.model_id
            WHERE f.asset_id IS NULL AND f.ignored_at IS NULL
              AND ($1 OR f.calendar_id = ANY($2))
            ORDER BY f.found_at DESC, f.path
            LIMIT 1000"#,
        all,
        &ids,
        signed_in.user.time_zone,
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|r| ListRow {
        id: r.pkid,
        path: r.path,
        shoot: r.shoot.map(|name| (name, r.follows.unwrap_or(false))),
        camera: r.camera,
        paperwork: paperwork_text(r.paperwork_kind.as_deref(), r.paperwork_number.as_deref()),
        calendar: r.calendar,
        video: r.video,
        kind: r.kind,
        size: size_text(r.size_bytes),
        modified: r.modified,
    })
    .collect();
    let upload_to = upload_choices(&mut conn, &signed_in.access).await?;
    let totals = sqlx::query!(
        r#"SELECT count(*) AS "found!",
                  count(*) FILTER (WHERE asset_id IS NULL AND ignored_at IS NULL) AS "open!"
             FROM found_files f
            WHERE $1 OR f.calendar_id = ANY($2)"#,
        all,
        &ids
    )
    .fetch_one(&mut *conn)
    .await?;
    render(ListPage {
        csrf_token: csrf::token(session).await?,
        rows,
        upload_to,
        totals: (totals.found, totals.open),
        kinds: kind_choices(&mut conn).await?,
        can_scan: may_scan(&signed_in.access),
        notice,
        error,
    })
}

async fn kind_choices(conn: &mut PgConnection) -> Result<Vec<KindChoice>, sqlx::Error> {
    Ok(
        sqlx::query!("SELECT pkid, label FROM asset_kinds WHERE is_active ORDER BY sort_order")
            .fetch_all(conn)
            .await?
            .into_iter()
            .map(|r| KindChoice {
                id: r.pkid,
                label: r.label,
            })
            .collect(),
    )
}

#[derive(Deserialize)]
struct CsrfForm {
    csrf_token: String,
}

/// "Look for new files". The scan itself is the server's work, like the hourly one.
async fn scan_now(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Form(form): Form<CsrfForm>,
) -> Result<Response, AppError> {
    csrf::verify(&session, &form.csrf_token).await?;
    if !may_scan(&signed_in.access) {
        return Err(AppError::Forbidden);
    }
    let to = match scan(&state.pool, &meta).await? {
        Some(done) => format!(
            "{PATH}?found={}&added={}&paper_filed={}&paper_left={}&paper_waiting={}",
            done.found,
            done.added,
            done.paperwork.filed,
            done.paperwork.left,
            done.paperwork.waiting
        ),
        None => format!("{PATH}?error=no_root"),
    };
    Ok(Redirect::to(&to).into_response())
}

/// The calendar a find is on, from the stored row. NotFound when there is no such find.
async fn stored_scope(pool: &PgPool, id: Uuid) -> Result<Scope, AppError> {
    sqlx::query_scalar!("SELECT calendar_id FROM found_files WHERE pkid = $1", id)
        .fetch_optional(pool)
        .await?
        .map(Scope::Calendar)
        .ok_or(AppError::NotFound)
}

/// Several ticked finds at once: `ids` repeated, `action` add or ignore, and for add an
/// optional `kind_id` for the ticked files with no kind guessed.
async fn bulk(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, AppError> {
    let field = |name: &str| {
        fields
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
            .unwrap_or_default()
    };
    csrf::verify(&session, field("csrf_token")).await?;
    let ids: Vec<Uuid> = fields
        .iter()
        .filter(|(k, _)| k == "ids")
        .filter_map(|(_, v)| Uuid::parse_str(v).ok())
        .collect();
    let adding = match field("action") {
        "add" => true,
        "ignore" => false,
        "file" => {
            if ids.is_empty() {
                return Ok(Redirect::to(&format!("{PATH}?error=none_ticked")).into_response());
            }
            return file_many(
                &state,
                &signed_in,
                &session,
                &meta,
                field("csrf_token"),
                &ids,
            )
            .await;
        }
        _ => return Err(AppError::BadRequest),
    };
    if ids.is_empty() {
        return Ok(Redirect::to(&format!("{PATH}?error=none_ticked")).into_response());
    }
    let rows = sqlx::query!(
        "SELECT pkid, calendar_id, kind_id, video_id, path FROM found_files
          WHERE pkid = ANY($1) AND asset_id IS NULL AND ignored_at IS NULL",
        &ids
    )
    .fetch_all(&state.pool)
    .await?;
    let access = &signed_in.access;
    for row in &rows {
        let at = Scope::Calendar(row.calendar_id);
        access.require(Screen::FoundFiles, Permission::Modify, at)?;
        if adding {
            access.require(Screen::Assets, Permission::Insert, at)?;
        }
    }
    let chosen_kind = Uuid::parse_str(field("kind_id")).ok();
    if adding && chosen_kind.is_none() && rows.iter().any(|r| r.kind_id.is_none()) {
        return Ok(Redirect::to(&format!("{PATH}?error=no_kind")).into_response());
    }
    // Every row was checked above; this opens the audit transaction (and checks CSRF again).
    let Some(first) = rows.first() else {
        return Ok(Redirect::to(PATH).into_response());
    };
    let need = Need::Screen(
        Screen::FoundFiles,
        Permission::Modify,
        Scope::Calendar(first.calendar_id),
    );
    let mut tx = write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        field("csrf_token"),
        need,
    )
    .await?;
    let mut done = 0;
    if adding {
        for row in &rows {
            let Some(kind_id) = row.kind_id.or(chosen_kind) else {
                continue;
            };
            let added = add_asset(
                &mut tx,
                row.pkid,
                kind_id,
                &name_of(&row.path),
                row.video_id,
            )
            .await;
            match added {
                Ok(Some(_)) => done += 1,
                Ok(None) => {}
                Err(err) => {
                    drop(tx);
                    let message = refusal(&err).ok_or(AppError::Database(err))?;
                    return render_list(&state, &signed_in, &session, None, Some(message)).await;
                }
            }
        }
    } else {
        let ids: Vec<Uuid> = rows.iter().map(|r| r.pkid).collect();
        done = sqlx::query!(
            "UPDATE found_files SET ignored_at = now()
              WHERE pkid = ANY($1) AND asset_id IS NULL AND ignored_at IS NULL",
            &ids
        )
        .execute(&mut *tx)
        .await?
        .rows_affected() as usize;
    }
    tx.commit().await?;
    let what = if adding { "added" } else { "ignored" };
    Ok(Redirect::to(&format!("{PATH}?{what}={done}")).into_response())
}

/// A label as people read it: "Main brand · Advent hope · Studio A · slate 42 · Sermon".
fn slate_text(label: &serde_json::Value) -> String {
    ["client", "project", "location", "id", "name"]
        .iter()
        .filter_map(|key| match label.get(key)? {
            serde_json::Value::String(text) if !text.trim().is_empty() => Some(text.clone()),
            serde_json::Value::Number(n) => Some(format!("slate {n}")),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

fn refusal(err: &sqlx::Error) -> Option<String> {
    write::refusal_message(err, |name| match name {
        "found_files_video_on_calendar" | "video_assets_video_on_calendar" => {
            Some("That video is on another calendar. Pick one from this file's calendar.")
        }
        "found_files_asset_unique" => Some("That asset already has a file from this list."),
        _ => None,
    })
}

/// The list's words for a paperwork label read from a find, from its kind code and number.
fn paperwork_text(kind: Option<&str>, number: Option<&str>) -> Option<String> {
    let what = match crate::paperwork::Kind::parse(kind?)? {
        crate::paperwork::Kind::TalentRelease => "Signed talent release",
        crate::paperwork::Kind::LocationRelease => "Signed location release",
        crate::paperwork::Kind::Folder => "Paperwork for a folder",
    };
    Some(format!("{what}, form {}", number?))
}

// ===== Uploading into a calendar's inbox =====

/// A calendar whose `inbox/` folder an upload may go into.
struct UploadChoice {
    id: Uuid,
    name: String,
}

/// Uploads land in the calendar's `inbox/`, the place for unsorted arrivals (docs/nas-layout.md).
fn inbox_of(calendar_folder: &str) -> String {
    format!("{calendar_folder}/inbox")
}

/// The live calendars with a folder on the NAS where the person may act on finds.
async fn upload_choices(
    conn: &mut PgConnection,
    access: &Access,
) -> Result<Vec<UploadChoice>, sqlx::Error> {
    let (all, ids) = calendar_filter(access.calendars(Screen::FoundFiles, Permission::Modify));
    if !all && ids.is_empty() {
        return Ok(Vec::new());
    }
    Ok(sqlx::query!(
        "SELECT pkid, name FROM calendars
          WHERE archived_at IS NULL AND folder_path IS NOT NULL AND ($1 OR pkid = ANY($2))
          ORDER BY name",
        all,
        &ids
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|r| UploadChoice {
        id: r.pkid,
        name: r.name,
    })
    .collect())
}

/// "Upload into the inbox": files sent from the browser go into the picked calendar's
/// `inbox/` and become finds there at once, named as the uploader's in the audit log. The
/// slate reader then reads them (a shoot's slate, or a signed release form's code) like any
/// other find.
async fn upload(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    form: axum::extract::Multipart,
) -> Result<Response, AppError> {
    if !may_scan(&signed_in.access) {
        return Err(AppError::Forbidden);
    }
    let mut conn = state.pool.acquire().await?;
    let Some(root) = files::root(&mut conn).await? else {
        return Ok(Redirect::to(&format!("{PATH}?error=no_root")).into_response());
    };
    drop(conn);
    let received = match crate::uploads::receive_all(form, &session, &root.path, |_| None).await? {
        Ok(received) => received,
        Err(message) => {
            return render_list(&state, &signed_in, &session, None, Some(message)).await
        }
    };
    let calendar_id = received[0]
        .fields
        .get("calendar_id")
        .and_then(|id| id.parse::<Uuid>().ok())
        .ok_or(AppError::BadRequest)?;
    let scope = Scope::Calendar(calendar_id);
    signed_in
        .access
        .require(Screen::FoundFiles, Permission::Modify, scope)?;
    let mut conn = state.pool.acquire().await?;
    let folder = sqlx::query_scalar!(
        "SELECT folder_path FROM calendars WHERE pkid = $1 AND archived_at IS NULL",
        calendar_id
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(AppError::NotFound)?;
    let Some(folder) = folder else {
        drop(conn);
        let message = "That calendar has no folder on the NAS yet. An admin gives it one first.";
        return render_list(&state, &signed_in, &session, None, Some(message.into())).await;
    };
    let rules = load_rules(&mut conn).await?;
    drop(conn);
    let inbox = inbox_of(&folder);
    let dirs: Vec<&str> = inbox.split('/').collect();
    let kind_id = rule_for(&rules, &dirs).and_then(|rule| rule.kind_id);
    let mut done = 0;
    for file in received {
        let name = file.name.clone();
        let size = i64::try_from(
            tokio::fs::metadata(file.staged())
                .await
                .map_err(|_| AppError::Internal)?
                .len(),
        )
        .unwrap_or(i64::MAX);
        let path = match file.place(&root.path, &inbox, &name).await? {
            Ok(path) => path,
            Err(message) => {
                return render_list(&state, &signed_in, &session, None, Some(message)).await
            }
        };
        let mut tx = audit::begin(&state.pool, Some(signed_in.user.pkid), &meta).await?;
        let saved = sqlx::query!(
            "INSERT INTO found_files (calendar_id, path, size_bytes, modified_at, kind_id)
             VALUES ($1, $2, $3, now(), $4)
             ON CONFLICT (path) DO NOTHING",
            calendar_id,
            path,
            size,
            kind_id
        )
        .execute(&mut *tx)
        .await;
        match saved {
            Ok(_) => tx.commit().await?,
            Err(err) => {
                drop(tx);
                // Not listed: the next look for new files lists it instead.
                tracing::warn!(path, "an uploaded file couldn't be listed: {err}");
            }
        }
        done += 1;
    }
    crate::slates::read_soon(state.pool.clone());
    Ok(Redirect::to(&format!("{PATH}?uploaded={done}")).into_response())
}

// ===== One find =====

struct VideoChoice {
    id: Uuid,
    title: String,
}

struct AssetChoice {
    id: Uuid,
    label: String,
}

#[derive(Template)]
#[template(path = "found_files/show.html")]
struct ShowPage {
    csrf_token: String,
    id: Uuid,
    path: String,
    copy_path: Option<String>,
    preview: Option<&'static str>,
    calendar: String,
    size: String,
    modified: String,
    found: String,
    video_id: Option<Uuid>,
    video: Option<String>,
    kind_id: Option<Uuid>,
    kind: Option<String>,
    /// What became of it: the asset it is now, or when it was ignored.
    asset: Option<(Uuid, String)>,
    ignored: Option<String>,
    can_modify: bool,
    can_add: bool,
    can_match: bool,
    name: String,
    kinds: Vec<KindChoice>,
    videos: Vec<VideoChoice>,
    planned: Vec<AssetChoice>,
    shoot: Option<ShootView>,
    slate: SlateView,
    /// What the file says made it ("Sony ILME-FX3, serial 5012345"), when it says anything.
    device: Option<String>,
    /// The piece of gear that matched it, and whether by serial number.
    camera: Option<(Uuid, String, bool)>,
    /// May move it into its shoot's folder (an inbox find with a shoot by slate).
    can_file: bool,
    /// The app's paperwork its label names (a signed release form), when it is that.
    paperwork: Option<crate::paperwork::Found>,
    /// May file it as that paperwork, as the paperwork inbox would.
    can_file_paperwork: bool,
    /// Where it went when it was filed as paperwork.
    filed: Option<String>,
    error: Option<String>,
}

/// What the find's slate says, on its page.
enum SlateView {
    /// Not read yet: video and sound wait for ffmpeg, and reading takes a while.
    Unread,
    /// Read, and it carries no slate of its own.
    None,
    /// Its own slate: from a QR code or from timecode, and what it says.
    Own { from_qr: bool, text: String },
}

/// The shoot a find is filed under by slate.
struct ShootView {
    id: Uuid,
    name: String,
    /// The QR slate before it in its folder, when it has no slate of its own.
    after: Option<String>,
}

async fn show(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    show_page(&state, &signed_in, &session, id, None).await
}

async fn show_page(
    state: &AppState,
    signed_in: &SignedIn,
    session: &Session,
    id: Uuid,
    error: Option<String>,
) -> Result<Response, AppError> {
    let scope = stored_scope(&state.pool, id).await?;
    let access = &signed_in.access;
    access.require(Screen::FoundFiles, Permission::View, scope)?;
    let mut conn = state.pool.acquire().await?;
    let zone = &signed_in.user.time_zone;
    let f = sqlx::query!(
        r#"SELECT f.calendar_id, f.path, c.name AS calendar, f.size_bytes, f.video_id, f.kind_id,
                  v.working_title AS "video?", k.label AS "kind?", f.asset_id,
                  a.name AS "asset_name?",
                  to_char(f.modified_at AT TIME ZONE $2, 'YYYY-MM-DD HH24:MI') AS "modified!",
                  to_char(f.found_at AT TIME ZONE $2, 'YYYY-MM-DD HH24:MI') AS "found!",
                  to_char(f.ignored_at AT TIME ZONE $2, 'YYYY-MM-DD HH24:MI') AS "ignored",
                  ps.filed_path AS "filed?"
             FROM found_files f
             LEFT JOIN paperwork_scans ps ON ps.pkid = f.filed_scan_id
             JOIN calendars c ON c.pkid = f.calendar_id
             LEFT JOIN videos v ON v.pkid = f.video_id
             LEFT JOIN asset_kinds k ON k.pkid = f.kind_id
             LEFT JOIN assets a ON a.pkid = f.asset_id
            WHERE f.pkid = $1"#,
        id,
        zone
    )
    .fetch_one(&mut *conn)
    .await?;
    let open = f.asset_id.is_none() && f.ignored.is_none();
    let can_modify = open && access.allows(Screen::FoundFiles, Permission::Modify, scope);
    let can_add = can_modify && access.allows(Screen::Assets, Permission::Insert, scope);
    let can_match = can_modify && access.allows(Screen::Assets, Permission::Modify, scope);
    let videos = if can_add {
        sqlx::query!(
            "SELECT v.pkid, v.working_title FROM videos v
              WHERE v.calendar_id = $1 AND v.archived_at IS NULL
              ORDER BY v.working_title",
            f.calendar_id
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|r| VideoChoice {
            id: r.pkid,
            title: r.working_title,
        })
        .collect()
    } else {
        Vec::new()
    };
    // Assets still waiting for a file, the guessed video's first.
    let planned = if can_match {
        sqlx::query!(
            r#"SELECT a.pkid, a.name, k.label AS kind,
                      (SELECT string_agg(DISTINCT v.working_title, ', ')
                         FROM video_assets va JOIN videos v ON v.pkid = va.video_id
                        WHERE va.asset_id = a.pkid AND va.archived_at IS NULL) AS videos,
                      EXISTS (SELECT 1 FROM video_assets va
                               WHERE va.asset_id = a.pkid AND va.video_id = $2
                                 AND va.archived_at IS NULL)
                      OR EXISTS (SELECT 1 FROM segment_assets sa
                                   JOIN segments s ON s.pkid = sa.segment_id
                                  WHERE sa.asset_id = a.pkid AND s.video_id = $2
                                    AND sa.archived_at IS NULL) AS "on_video!"
                 FROM assets a JOIN asset_kinds k ON k.pkid = a.kind_id
                WHERE a.calendar_id = $1 AND a.archived_at IS NULL AND a.file_path IS NULL
                ORDER BY 5 DESC, a.kind_id = $3 DESC, lower(a.name)
                LIMIT 500"#,
            f.calendar_id,
            f.video_id,
            f.kind_id
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|r| AssetChoice {
            id: r.pkid,
            label: match r.videos {
                Some(videos) => format!("{} ({}, {videos})", r.name, r.kind),
                None => format!("{} ({})", r.name, r.kind),
            },
        })
        .collect()
    } else {
        Vec::new()
    };
    let read = sqlx::query!(
        "SELECT from_qr, label FROM found_file_slates WHERE found_file_id = $1",
        id
    )
    .fetch_optional(&mut *conn)
    .await?;
    let paperwork = match read.as_ref().and_then(|r| r.label.clone()) {
        Some(label) => match serde_json::from_value::<field_label::LabelPayload>(label) {
            Ok(label) => crate::paperwork::found(&mut conn, &label).await?,
            Err(_) => None,
        },
        None => None,
    };
    let can_file_paperwork = can_modify
        && paperwork
            .as_ref()
            .is_some_and(|p| crate::paperwork::may_file(access, p.kind));
    let slate = match read {
        None => SlateView::Unread,
        Some(r) => match (r.from_qr, r.label) {
            (Some(from_qr), Some(label)) => SlateView::Own {
                from_qr,
                text: slate_text(&label),
            },
            _ => SlateView::None,
        },
    };
    let shoot = sqlx::query!(
        "SELECT a.pkid, a.name, s.follows, s.slate_path
           FROM found_file_shoots s JOIN appointments a ON a.pkid = s.appointment_id
          WHERE s.found_file_id = $1",
        id
    )
    .fetch_optional(&mut *conn)
    .await?
    .map(|r| ShootView {
        id: r.pkid,
        name: r.name,
        after: r.follows.unwrap_or(false).then_some(r.slate_path).flatten(),
    });
    let device = sqlx::query!(
        "SELECT make, model, serial_number FROM found_file_cameras WHERE found_file_id = $1",
        id
    )
    .fetch_optional(&mut *conn)
    .await?
    .and_then(|r| {
        let mut text = [r.make, r.model]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ");
        if let Some(serial) = r.serial_number {
            if !text.is_empty() {
                text.push_str(", ");
            }
            text.push_str(&format!("serial {serial}"));
        }
        (!text.is_empty()).then_some(text)
    });
    let camera = sqlx::query!(
        r#"SELECT i.pkid, m.name || ' #' || i.asset_tag AS "label!", c.by_serial AS "by_serial!"
             FROM found_file_camera_matches c
             JOIN equipment_items i ON i.pkid = c.camera_id
             JOIN equipment_models m ON m.pkid = i.model_id
            WHERE c.found_file_id = $1"#,
        id
    )
    .fetch_optional(&mut *conn)
    .await?
    .map(|r| (r.pkid, r.label, r.by_serial));
    let can_file = open
        && to_file(&mut conn, &[id]).await?.first().is_some_and(|f| {
            f.shoot_folder.is_some()
                && [f.calendar_id, f.shoot_calendar_id].iter().all(|c| {
                    access.allows(Screen::FoundFiles, Permission::Modify, Scope::Calendar(*c))
                })
        });
    let root = files::root(&mut conn).await?;
    render(ShowPage {
        paperwork,
        can_file_paperwork,
        filed: f.filed.clone(),
        shoot,
        slate,
        device,
        camera,
        can_file,
        csrf_token: csrf::token(session).await?,
        id,
        copy_path: root.map(|r| files::full_path(&r.path, &f.path)),
        preview: files::Preview::of(&f.path).map(|p| p.name()),
        name: name_of(&f.path),
        path: f.path,
        calendar: f.calendar,
        size: size_text(f.size_bytes),
        modified: f.modified,
        found: f.found,
        video_id: f.video_id,
        video: f.video,
        kind_id: f.kind_id,
        kind: f.kind,
        asset: f.asset_id.map(|a| (a, f.asset_name.unwrap_or_default())),
        ignored: if f.filed.is_none() { f.ignored } else { None },
        can_modify,
        can_add,
        can_match,
        kinds: if can_add {
            kind_choices(&mut conn).await?
        } else {
            Vec::new()
        },
        videos,
        planned,
        error,
    })
}

/// Streams the file for a preview, like an asset's.
async fn file(
    State(state): State<AppState>,
    signed_in: SignedIn,
    Path(id): Path<Uuid>,
    request: Request,
) -> Result<Response, AppError> {
    let scope = stored_scope(&state.pool, id).await?;
    signed_in
        .access
        .require(Screen::FoundFiles, Permission::View, scope)?;
    let mut conn = state.pool.acquire().await?;
    let path = sqlx::query_scalar!("SELECT path FROM found_files WHERE pkid = $1", id)
        .fetch_one(&mut *conn)
        .await?;
    files::send(&mut conn, &path, request).await
}

#[derive(Deserialize)]
struct AddForm {
    csrf_token: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    kind_id: String,
    #[serde(default)]
    video_id: String,
}

async fn add_one(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    Form(form): Form<AddForm>,
) -> Result<Response, AppError> {
    let scope = stored_scope(&state.pool, id).await?;
    signed_in
        .access
        .require(Screen::Assets, Permission::Insert, scope)?;
    let mut tx = write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        &form.csrf_token,
        Need::Screen(Screen::FoundFiles, Permission::Modify, scope),
    )
    .await?;
    let name = form.name.trim();
    let (Some(kind_id), false) = (Uuid::parse_str(&form.kind_id).ok(), name.is_empty()) else {
        drop(tx);
        let message = "Give the asset a name and a kind.".to_string();
        return show_page(&state, &signed_in, &session, id, Some(message)).await;
    };
    let video_id = Uuid::parse_str(&form.video_id).ok();
    match add_asset(&mut tx, id, kind_id, name, video_id).await {
        Ok(Some(asset)) => {
            tx.commit().await?;
            Ok(Redirect::to(&format!("/assets/{asset}")).into_response())
        }
        Ok(None) => Ok(Redirect::to(&format!("{PATH}/{id}")).into_response()),
        Err(err) => {
            drop(tx);
            let message = refusal(&err).ok_or(AppError::Database(err))?;
            show_page(&state, &signed_in, &session, id, Some(message)).await
        }
    }
}

#[derive(Deserialize)]
struct MatchForm {
    csrf_token: String,
    #[serde(default)]
    asset_id: String,
}

/// Gives a planned asset on the same calendar, still without a file, this file.
async fn match_one(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    Form(form): Form<MatchForm>,
) -> Result<Response, AppError> {
    let scope = stored_scope(&state.pool, id).await?;
    signed_in
        .access
        .require(Screen::Assets, Permission::Modify, scope)?;
    let mut tx = write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        &form.csrf_token,
        Need::Screen(Screen::FoundFiles, Permission::Modify, scope),
    )
    .await?;
    let refused = |message: &str| show_page(&state, &signed_in, &session, id, Some(message.into()));
    let Ok(asset) = Uuid::parse_str(&form.asset_id) else {
        drop(tx);
        return refused("Pick the asset this file is for.").await;
    };
    let Some(found) = sqlx::query!(
        "SELECT calendar_id, path FROM found_files
          WHERE pkid = $1 AND asset_id IS NULL AND ignored_at IS NULL FOR UPDATE",
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(Redirect::to(&format!("{PATH}/{id}")).into_response());
    };
    let given = sqlx::query!(
        "UPDATE assets SET file_path = $3
          WHERE pkid = $1 AND calendar_id = $2 AND file_path IS NULL AND archived_at IS NULL",
        asset,
        found.calendar_id,
        found.path
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if given == 0 {
        drop(tx);
        return refused("That asset already has a file, or isn't on this file's calendar.").await;
    }
    sqlx::query!(
        "UPDATE found_files SET asset_id = $2, kind_id = (SELECT kind_id FROM assets WHERE pkid = $2)
          WHERE pkid = $1",
        id,
        asset
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Redirect::to(&format!("/assets/{asset}")).into_response())
}

async fn ignore_one(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    Form(form): Form<CsrfForm>,
) -> Result<Response, AppError> {
    let scope = stored_scope(&state.pool, id).await?;
    let mut tx = write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        &form.csrf_token,
        Need::Screen(Screen::FoundFiles, Permission::Modify, scope),
    )
    .await?;
    let done = sqlx::query!(
        "UPDATE found_files SET ignored_at = now()
          WHERE pkid = $1 AND asset_id IS NULL AND ignored_at IS NULL",
        id
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    tx.commit().await?;
    Ok(Redirect::to(&format!("{PATH}?ignored={done}")).into_response())
}

// ===== Filing inbox finds by their slates =====

/// An open find, its shoot by slate, and where that shoot keeps its footage.
struct ToFile {
    id: Uuid,
    path: String,
    calendar_id: Uuid,
    shoot_calendar_id: Uuid,
    shoot_video_id: Uuid,
    shoot_folder: Option<String>,
}

/// The finds among `ids` that are still open, in an `inbox/` folder, and whose slate names a
/// live shoot.
async fn to_file(conn: &mut PgConnection, ids: &[Uuid]) -> Result<Vec<ToFile>, sqlx::Error> {
    Ok(sqlx::query!(
        "SELECT f.pkid, f.path, f.calendar_id, a.calendar_id AS shoot_calendar_id,
                a.video_id, a.folder_path
           FROM found_files f
           JOIN found_file_shoots s ON s.found_file_id = f.pkid
           JOIN appointments a ON a.pkid = s.appointment_id AND a.archived_at IS NULL
          WHERE f.pkid = ANY($1) AND f.asset_id IS NULL AND f.ignored_at IS NULL
          ORDER BY f.path",
        ids
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .filter(|r| crate::slates::in_inbox(&r.path))
    .map(|r| ToFile {
        id: r.pkid,
        path: r.path,
        calendar_id: r.calendar_id,
        shoot_calendar_id: r.shoot_calendar_id,
        shoot_video_id: r.video_id,
        shoot_folder: r.folder_path,
    })
    .collect())
}

/// Moving a find into its shoot takes Found files modify where it is and where it goes.
fn require_filing(access: &Access, find: &ToFile) -> Result<(), AppError> {
    for calendar in [find.calendar_id, find.shoot_calendar_id] {
        access.require(
            Screen::FoundFiles,
            Permission::Modify,
            Scope::Calendar(calendar),
        )?;
    }
    Ok(())
}

/// "Move into the shoot's folder": an inbox find whose slate names a shoot goes into that
/// shoot's `media/` (or `stills/` for a photo), and is then on the shoot's calendar and video.
async fn file_one(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    Form(form): Form<CsrfForm>,
) -> Result<Response, AppError> {
    let scope = stored_scope(&state.pool, id).await?;
    let mut conn = state.pool.acquire().await?;
    let Some(find) = to_file(&mut conn, &[id]).await?.pop() else {
        drop(conn);
        return show_page(&state, &signed_in, &session, id, Some(NONE_TO_FILE.into())).await;
    };
    drop(conn);
    require_filing(&signed_in.access, &find)?;
    let mut tx = write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        &form.csrf_token,
        Need::Screen(Screen::FoundFiles, Permission::Modify, scope),
    )
    .await?;
    let (Some(root), Some(folder)) = (files::root(&mut tx).await?, find.shoot_folder.as_deref())
    else {
        drop(tx);
        let message = "The shoot has no folder on the NAS yet, or there is no file root.";
        return show_page(&state, &signed_in, &session, id, Some(message.into())).await;
    };
    let filed = crate::slates::file_into_shoot(
        &mut tx,
        &root.path,
        id,
        &find.path,
        folder,
        find.shoot_calendar_id,
        find.shoot_video_id,
    )
    .await?;
    match filed {
        Ok(_) => {
            tx.commit().await?;
            Ok(Redirect::to(&format!("{PATH}/{id}")).into_response())
        }
        Err(message) => {
            drop(tx);
            show_page(&state, &signed_in, &session, id, Some(message)).await
        }
    }
}

/// "File it": an open find whose label is the app's paperwork (a signed release form) is
/// filed as the paperwork inbox would file it: moved into the person's or the place's
/// paperwork folder and made their signed release. Takes Found files modify on its calendar and
/// what filing that paperwork takes (`paperwork::may_file`).
async fn file_paperwork(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    Form(form): Form<CsrfForm>,
) -> Result<Response, AppError> {
    csrf::verify(&session, &form.csrf_token).await?;
    let scope = stored_scope(&state.pool, id).await?;
    let access = &signed_in.access;
    access.require(Screen::FoundFiles, Permission::Modify, scope)?;
    let mut conn = state.pool.acquire().await?;
    let f = sqlx::query!(
        r#"SELECT f.path, s.label AS "label?"
             FROM found_files f LEFT JOIN found_file_slates s ON s.found_file_id = f.pkid
            WHERE f.pkid = $1 AND f.asset_id IS NULL AND f.ignored_at IS NULL"#,
        id
    )
    .fetch_optional(&mut *conn)
    .await?;
    let found = match f.as_ref().and_then(|f| f.label.clone()) {
        Some(label) => match serde_json::from_value::<field_label::LabelPayload>(label) {
            Ok(label) => crate::paperwork::found(&mut conn, &label).await?,
            Err(_) => None,
        },
        None => None,
    };
    let (Some(f), Some(found)) = (f, found) else {
        drop(conn);
        let message = "This file isn't open, or no paperwork label was read from it.";
        return show_page(&state, &signed_in, &session, id, Some(message.into())).await;
    };
    if !crate::paperwork::may_file(access, found.kind) {
        return Err(AppError::Forbidden);
    }
    let Some(root) = files::root(&mut conn).await? else {
        drop(conn);
        return show_page(&state, &signed_in, &session, id, Some(NO_ROOT.into())).await;
    };
    drop(conn);
    let filed = crate::paperwork::file_found(
        &state.pool,
        signed_in.user.pkid,
        &meta,
        &root.path,
        id,
        &f.path,
    )
    .await?;
    match filed {
        Ok(_) => Ok(Redirect::to(&format!("{PATH}/{id}")).into_response()),
        Err(message) => show_page(&state, &signed_in, &session, id, Some(message)).await,
    }
}

/// The ticked finds that can be moved into their shoots, all at once. Refused as a whole when
/// the person may not move one of them.
async fn file_many(
    state: &AppState,
    signed_in: &SignedIn,
    session: &Session,
    meta: &RequestMeta,
    csrf_token: &str,
    ids: &[Uuid],
) -> Result<Response, AppError> {
    let mut conn = state.pool.acquire().await?;
    let finds: Vec<ToFile> = to_file(&mut conn, ids)
        .await?
        .into_iter()
        .filter(|f| f.shoot_folder.is_some())
        .collect();
    drop(conn);
    for find in &finds {
        require_filing(&signed_in.access, find)?;
    }
    let Some(first) = finds.first() else {
        return Ok(Redirect::to(&format!("{PATH}?error=none_to_file")).into_response());
    };
    let need = Need::Screen(
        Screen::FoundFiles,
        Permission::Modify,
        Scope::Calendar(first.calendar_id),
    );
    let mut tx = write::begin(&state.pool, signed_in, session, meta, csrf_token, need).await?;
    let Some(root) = files::root(&mut tx).await? else {
        return Ok(Redirect::to(&format!("{PATH}?error=no_root")).into_response());
    };
    let mut done = 0;
    for find in &finds {
        let Some(folder) = find.shoot_folder.as_deref() else {
            continue;
        };
        let filed = crate::slates::file_into_shoot(
            &mut tx,
            &root.path,
            find.id,
            &find.path,
            folder,
            find.shoot_calendar_id,
            find.shoot_video_id,
        )
        .await?;
        if let Err(message) = filed {
            // The ones already moved stay filed.
            tx.commit().await?;
            return render_list(state, signed_in, session, None, Some(message)).await;
        }
        done += 1;
    }
    tx.commit().await?;
    Ok(Redirect::to(&format!("{PATH}?filed={done}")).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MUSIC: Uuid = Uuid::from_u128(1);
    const PHOTO: Uuid = Uuid::from_u128(2);
    const A_ROLL: Uuid = Uuid::from_u128(3);

    fn rules() -> Vec<Rule> {
        vec![
            Rule::new("library/music", Some(MUSIC), true),
            Rule::new("shoots", Some(A_ROLL), false),
            Rule::new("stills", Some(PHOTO), false),
            Rule::new("project", None, false),
        ]
    }

    fn kind(path: &str) -> Option<Uuid> {
        let rules = rules();
        let dirs: Vec<&str> = path.split('/').collect();
        rule_for(&rules, &dirs).and_then(|r| r.kind_id)
    }

    #[test]
    fn the_rule_nearest_the_file_wins() {
        assert_eq!(kind("main/library/music"), Some(MUSIC));
        assert_eq!(
            kind("main/sunday/E012/shoots/2026-12-01_x/A-cam"),
            Some(A_ROLL)
        );
        assert_eq!(
            kind("main/sunday/E012/shoots/2026-12-01_x/stills"),
            Some(PHOTO)
        );
        // A run of names must be whole and in order.
        assert_eq!(kind("main/music/library"), None);
        assert_eq!(kind("main/library/music-old"), None);
        assert_eq!(kind("main/inbox"), None);
    }

    #[test]
    fn a_longer_rule_ending_at_the_same_folder_wins() {
        let rules = vec![
            Rule::new("music", Some(A_ROLL), false),
            Rule::new("library/music", Some(MUSIC), false),
        ];
        let dirs = ["main", "library", "music"];
        assert_eq!(rule_for(&rules, &dirs).unwrap().kind_id, Some(MUSIC));
    }

    #[test]
    fn walking_skips_hidden_linked_private_and_kindless_folders_projects_and_folder_files() {
        let root = std::env::temp_dir().join(format!("mcm-walk-{}", Uuid::new_v4()));
        for dir in [
            "main/library/music",
            "main/E1/project/cache",
            "main/paperwork",
            "main/.trash",
            "main/inbox",
        ] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        for file in [
            "main/library/music/theme.wav",
            "main/E1/project/cut.kdenlive",
            "main/E1/show_E001.kdenlive",
            "main/E1/media-calendar.toml",
            "main/paperwork/release.pdf",
            "main/.trash/old.wav",
            "main/inbox/.DS_Store",
            "main/inbox/new.mov",
            "main/inbox/back\\slash.mov",
        ] {
            std::fs::write(root.join(file), b"x").unwrap();
        }
        std::os::unix::fs::symlink(root.join("main/library"), root.join("main/inbox/link"))
            .unwrap();
        let mut seen = walk(&root, "main", &rules());
        seen.sort_by(|a, b| a.path.cmp(&b.path));
        let paths: Vec<_> = seen.iter().map(|s| s.path.as_str()).collect();
        assert_eq!(
            paths,
            ["main/inbox/new.mov", "main/library/music/theme.wav"]
        );
        assert_eq!(seen[1].kind_id, Some(MUSIC));
        assert!(seen[1].auto_add);
        assert_eq!(seen[0].kind_id, None);
        assert_eq!(seen[0].size, 1);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn names_and_sizes_read_well() {
        assert_eq!(name_of("main/library/music/Theme song.wav"), "Theme song");
        assert_eq!(name_of("main/inbox/README"), "README");
        assert_eq!(size_text(999), "999 bytes");
        assert_eq!(size_text(1_500_000), "1.5 MB");
        assert_eq!(size_text(42_000_000_000), "42.0 GB");
    }
}
