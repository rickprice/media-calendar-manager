//! The folders that should always be on the NAS (docs/nas-layout.md, "Setting it up"): the
//! company's `_company/` tree, and in each live calendar's folder its inbox, shoots, paperwork
//! and a library folder for every active asset kind; and every paperwork folder an admin named. Missing ones are made when the file root
//! is saved, by "Create missing folders" under Admin > Settings, and before every hourly scan.
//! Folders are only ever made: nothing is moved, renamed or deleted.

use sqlx::PgPool;

use crate::{error::AppError, files, uploads};

/// The company's folders, below the file root.
pub const COMPANY: [&str; 10] = [
    "_company/gear",
    "_company/fonts",
    "_company/templates/kdenlive",
    "_company/templates/titles",
    "_company/templates/luts",
    "_company/templates/render-presets",
    crate::paperwork::INBOX,
    "_company/paperwork/talent",
    "_company/paperwork/locations",
    crate::release_forms::FORMS_DIR,
];

/// Every calendar's folders, below its own folder (the library's come from the asset kinds).
pub const CALENDAR: [&str; 3] = ["inbox", "shoots", "paperwork/clearances"];

/// Every folder that should exist, below the file root, in order.
pub async fn wanted(pool: &PgPool) -> Result<Vec<String>, sqlx::Error> {
    let calendars: Vec<String> = sqlx::query_scalar!(
        r#"SELECT folder_path AS "folder_path!" FROM calendars
            WHERE archived_at IS NULL AND folder_path IS NOT NULL ORDER BY folder_path"#
    )
    .fetch_all(pool)
    .await?;
    let library: Vec<String> = sqlx::query_scalar!(
        "SELECT DISTINCT library_folder FROM asset_kinds WHERE is_active ORDER BY 1"
    )
    .fetch_all(pool)
    .await?;
    // The folders admins named under Admin > Paperwork folders, which cover sheets file into.
    let paperwork: Vec<String> = sqlx::query_scalar!(
        "SELECT folder_path FROM paperwork_folders WHERE archived_at IS NULL ORDER BY folder_path"
    )
    .fetch_all(pool)
    .await?;
    let mut all: Vec<String> = COMPANY.iter().map(|f| f.to_string()).collect();
    all.extend(paperwork);
    for calendar in calendars {
        all.extend(CALENDAR.iter().map(|f| format!("{calendar}/{f}")));
        all.extend(library.iter().map(|f| format!("{calendar}/library/{f}")));
    }
    Ok(all)
}

/// What one run made, and what it couldn't.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Made {
    pub made: Vec<String>,
    pub failed: Vec<String>,
}

/// Makes every wanted folder that is missing. None when there is no file root, or when the
/// root isn't a folder the server can see (the NAS isn't mounted). With `only_if_in_use`, also
/// None when the root is empty: an empty mount point may be a NAS that isn't mounted, and the
/// automatic runs must not fill the server's own disk.
pub async fn make_missing(pool: &PgPool, only_if_in_use: bool) -> Result<Option<Made>, AppError> {
    let mut conn = pool.acquire().await?;
    let Some(root) = files::root(&mut conn).await? else {
        return Ok(None);
    };
    drop(conn);
    let Ok(mut entries) = tokio::fs::read_dir(&root.path).await else {
        return Ok(None);
    };
    if only_if_in_use && entries.next_entry().await.ok().flatten().is_none() {
        return Ok(None);
    }
    let mut done = Made::default();
    for folder in wanted(pool).await? {
        let path = std::path::Path::new(&root.path).join(&folder);
        if tokio::fs::metadata(&path).await.is_ok_and(|m| m.is_dir()) {
            continue;
        }
        match uploads::make_folder(&root.path, &folder).await {
            Some(_) => done.made.push(folder),
            None => done.failed.push(folder),
        }
    }
    Ok(Some(done))
}
