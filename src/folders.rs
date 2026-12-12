//! Folders on the NAS (docs/nas-layout.md). Calendars, series, videos and appointments each keep
//! the folder their files live in, as a path below the file root. When one is made without a
//! folder typed in, the database suggests one from the names (`calendar_folder()` and the rest
//! in migration 0017) and it is saved. It never changes on its own after that: renaming a video
//! or moving its release leaves its files, and every saved path into them, where they are. The
//! one exception is an episode moved into another slot on its series page: it takes that
//! slot's number, and its folder is renamed on the NAS to match
//! ([`crate::library::wizard::move_to_slot`]).

use sqlx::PgConnection;
use uuid::Uuid;

use crate::{
    crud::form::{Field, FieldKind, Input},
    files,
};

/// The folders every video gets inside its own folder, all made together the first time the
/// video needs a folder on the NAS (docs/nas-layout.md, "Folders are made when they are
/// needed").
pub const EPISODE_FOLDERS: [&str; 12] = [
    "shoots",
    "project",
    "project/cache",
    "media/footage",
    "media/graphics",
    "media/photos",
    "media/audio",
    "captions",
    "thumbnails",
    "exports",
    "exports/review",
    "exports/master",
];

/// When `folder` (below the file root) is a video's folder or inside one, makes that video's
/// folder on the NAS with every one of [`EPISODE_FOLDERS`] that is missing, and its
/// `media-calendar.toml`, before something is put there. Folders are made lazily: saving a
/// video makes nothing on the NAS, the first upload, filed card or starter project does. A
/// folder that can't be made is left for the caller's own write to report. Returns the video.
pub async fn prepare(
    conn: &mut PgConnection,
    root: &str,
    folder: &str,
) -> Result<Option<Uuid>, sqlx::Error> {
    let Some(video) = sqlx::query!(
        r#"SELECT pkid, folder_path AS "folder!" FROM videos
            WHERE folder_path IS NOT NULL
              AND ($1 = folder_path OR starts_with($1, folder_path || '/'))
            ORDER BY length(folder_path) DESC LIMIT 1"#,
        folder
    )
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(None);
    };
    for sub in EPISODE_FOLDERS {
        if crate::uploads::make_folder(root, &format!("{}/{sub}", video.folder))
            .await
            .is_none()
        {
            tracing::warn!("couldn't make {}/{sub} in the file root", video.folder);
        }
    }
    if let Err(err) = crate::folder_files::refresh_with(conn, root, Some(video.pkid)).await {
        tracing::warn!("folder files for {}: {err:?}", video.folder);
    }
    Ok(Some(video.pkid))
}

/// The form field each of them carries.
pub const FIELD: Field = Field {
    name: "folder_path",
    label: "Folder on the NAS (optional)",
    kind: FieldKind::Text(1000),
    required: false,
    help: "Where its files are, inside the company file root. Leave it empty when adding one \
           and it is named for you from the names above; after that it never changes on its \
           own. Change it only when the folder really moved. Empty keeps it as it is.",
};

/// The message for a folder the database refused.
pub const REFUSED: &str = "Give a folder inside the file root, such as main-brand/sunday-service: \
                           no leading /, no . or .. parts, and not one something else already has.";

/// What a folder belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    Calendar,
    Series,
    Video,
    Appointment,
}

/// The folder typed on the form: relative to the file root where it can be made so, without a
/// trailing slash. None when empty.
pub async fn typed(conn: &mut PgConnection, input: &Input) -> Result<Option<String>, sqlx::Error> {
    let root = files::root(conn).await?;
    Ok(tidy(
        input.opt_text("folder_path"),
        root.as_ref().map(|r| r.path.as_str()),
    ))
}

/// A typed folder made relative to `root`, with no trailing slash.
pub fn tidy(typed: Option<String>, root: Option<&str>) -> Option<String> {
    files::tidy(typed, root)
        .map(|p| p.trim_end_matches('/').to_string())
        .filter(|p| !p.is_empty())
}

/// Gives `id` the folder suggested from its names, unless it already has one. A row whose
/// parent has no folder gets none.
pub async fn suggest(conn: &mut PgConnection, owner: Owner, id: Uuid) -> Result<(), sqlx::Error> {
    match owner {
        Owner::Calendar => {
            sqlx::query!(
                "UPDATE calendars SET folder_path = calendar_folder(pkid)
              WHERE pkid = $1 AND folder_path IS NULL",
                id
            )
            .execute(conn)
            .await?
        }
        Owner::Series => {
            sqlx::query!(
                "UPDATE series SET folder_path = series_folder(pkid)
              WHERE pkid = $1 AND folder_path IS NULL",
                id
            )
            .execute(conn)
            .await?
        }
        Owner::Video => {
            sqlx::query!(
                "UPDATE videos SET folder_path = video_folder(pkid)
              WHERE pkid = $1 AND folder_path IS NULL",
                id
            )
            .execute(conn)
            .await?
        }
        Owner::Appointment => {
            sqlx::query!(
                "UPDATE appointments SET folder_path = appointment_folder(pkid)
              WHERE pkid = $1 AND folder_path IS NULL",
                id
            )
            .execute(conn)
            .await?
        }
    };
    Ok(())
}

/// Saves the typed folder on `id`, or suggests one when none was typed and it has none.
/// Empty never clears a saved folder.
pub async fn save(
    conn: &mut PgConnection,
    owner: Owner,
    id: Uuid,
    typed: Option<String>,
) -> Result<(), sqlx::Error> {
    let Some(path) = typed else {
        return suggest(conn, owner, id).await;
    };
    match owner {
        Owner::Calendar => {
            sqlx::query!(
                "UPDATE calendars SET folder_path = $2 WHERE pkid = $1",
                id,
                path
            )
            .execute(conn)
            .await?
        }
        Owner::Series => {
            sqlx::query!(
                "UPDATE series SET folder_path = $2 WHERE pkid = $1",
                id,
                path
            )
            .execute(conn)
            .await?
        }
        Owner::Video => {
            sqlx::query!(
                "UPDATE videos SET folder_path = $2 WHERE pkid = $1",
                id,
                path
            )
            .execute(conn)
            .await?
        }
        Owner::Appointment => {
            sqlx::query!(
                "UPDATE appointments SET folder_path = $2 WHERE pkid = $1",
                id,
                path
            )
            .execute(conn)
            .await?
        }
    };
    Ok(())
}

/// Whether `constraint` is one of the folder checks, for the forms' refusal messages.
pub fn is_folder_constraint(constraint: &str) -> bool {
    constraint.ends_with("_folder_path_ok") || constraint.ends_with("_folder_path_unique")
}

/// A folder shown on a page: the saved path, and its full path under the file root to copy
/// (none when no file root is known).
pub struct View {
    pub path: String,
    pub copy: Option<String>,
}

/// The view of `path`.
pub async fn view(
    conn: &mut PgConnection,
    path: Option<String>,
) -> Result<Option<View>, sqlx::Error> {
    let Some(path) = path else {
        return Ok(None);
    };
    let copy = files::root(conn)
        .await?
        .map(|root| files::full_path(&root.path, &path));
    Ok(Some(View { path, copy }))
}

/// After an asset is saved: a file typed as a bare name (`intro.wav`, no folder) goes in the
/// folder suggested for it, the episode's when one video uses it, else the calendar's library
/// for its kind (`asset_folder()` in migration 0017). Left as typed when there is no such
/// folder.
pub async fn place_asset_file(conn: &mut PgConnection, asset_id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE assets SET file_path = asset_folder(pkid) || '/' || file_path
          WHERE pkid = $1 AND strpos(file_path, '/') = 0 AND asset_folder(pkid) IS NOT NULL",
        asset_id
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// The folder suggested for an asset's file, for its page.
pub async fn asset_folder(
    conn: &mut PgConnection,
    asset_id: Uuid,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar!("SELECT asset_folder($1)", asset_id)
        .fetch_one(conn)
        .await
}

#[cfg(test)]
mod tests {
    use super::tidy;

    #[test]
    fn typed_folders_are_tidied() {
        let root = Some("/mnt/media/media-calendar-manager");
        assert_eq!(
            tidy(
                Some("/mnt/media/media-calendar-manager/main-brand/".into()),
                root
            ),
            Some("main-brand".into())
        );
        assert_eq!(
            tidy(Some(r"main-brand\sunday-service\".into()), root),
            Some("main-brand/sunday-service".into())
        );
        assert_eq!(tidy(Some("  ".into()), root), None);
        assert_eq!(tidy(Some("/".into()), None), None);
    }
}
