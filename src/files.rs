//! Files on the company's shared storage. The app keeps one file root (an absolute folder on
//! the server) and paths below it: an asset's file, an equipment model's thumbnail. Opening one
//! sends the file from the server, after the same access check as the page it is on. Browsers
//! show pictures, video, audio, PDFs and plain text; anything else downloads, for the person's
//! own app to open.
//!
//! The root comes from the `FILE_ROOT` environment variable when it is set, otherwise from the
//! settings page (`app_settings.file_root`). The database refuses a stored path that could
//! reach above the root, and [`send`] checks again after following links on disk.

use std::path::{Path, PathBuf};

use axum::{
    body::Body,
    extract::Request,
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
};
use sqlx::PgConnection;
use tower::ServiceExt;
use tower_http::services::ServeFile;

use crate::error::AppError;

/// The environment variable that sets the file root, ahead of the settings page.
pub const ROOT_VAR: &str = "FILE_ROOT";

/// The file root in effect, and where it was set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Root {
    pub path: String,
    pub from_env: bool,
}

/// `FILE_ROOT`, tidied, when it is set to something.
pub fn env_root() -> Option<String> {
    std::env::var(ROOT_VAR)
        .ok()
        .and_then(|typed| tidy_root(&typed))
}

/// The file root in effect: `FILE_ROOT`, else the one saved on the settings page.
pub async fn root(conn: &mut PgConnection) -> Result<Option<Root>, sqlx::Error> {
    if let Some(path) = env_root() {
        return Ok(Some(Root {
            path,
            from_env: true,
        }));
    }
    let saved = sqlx::query_scalar!("SELECT file_root FROM app_settings")
        .fetch_one(conn)
        .await?;
    Ok(saved.map(|path| Root {
        path,
        from_env: false,
    }))
}

/// A root as typed: trimmed, backslashes as slashes, no trailing slash (except the root
/// folder `/` itself). None when empty. The database checks the rest.
pub fn tidy_root(typed: &str) -> Option<String> {
    let path = typed.trim().replace('\\', "/");
    if path.is_empty() {
        return None;
    }
    let trimmed = path.trim_end_matches('/');
    Some(if trimmed.is_empty() { "/" } else { trimmed }.to_string())
}

/// A path as typed, made relative to `root` where it can be: backslashes become slashes, a
/// full path inside the root loses the root, and a leading `./` goes. Anything still wrong
/// (a full path elsewhere, `..`) is left for the database to refuse with a message.
pub fn tidy(typed: Option<String>, root: Option<&str>) -> Option<String> {
    let mut path = typed?.trim().replace('\\', "/");
    if let Some(root) = root {
        let prefix = if root == "/" {
            "/".to_string()
        } else {
            format!("{root}/")
        };
        if let Some(rest) = path.strip_prefix(&prefix) {
            path = rest.to_string();
        }
    }
    while let Some(rest) = path.strip_prefix("./") {
        path = rest.to_string();
    }
    (!path.is_empty()).then_some(path)
}

/// The full path of `relative` on a computer where the root is at `root`: with backslashes
/// when the root looks like a Windows one (`Z:\Media`, `\\nas\media`), else slashes.
pub fn local_path(root: &str, relative: &str) -> String {
    let windows = root.contains('\\') || root.as_bytes().get(1) == Some(&b':');
    let sep = if windows { '\\' } else { '/' };
    let root = root.trim_end_matches(['/', '\\']);
    let relative = if windows {
        relative.replace('/', "\\")
    } else {
        relative.to_string()
    };
    format!("{root}{sep}{relative}")
}

/// The root to build copyable paths from for this person: their own, else the server's.
pub async fn local_root(
    conn: &mut PgConnection,
    user_id: uuid::Uuid,
) -> Result<Option<String>, sqlx::Error> {
    let own = sqlx::query_scalar!("SELECT local_file_root FROM users WHERE pkid = $1", user_id)
        .fetch_one(&mut *conn)
        .await?;
    Ok(match own {
        Some(own) => Some(own),
        None => root(conn).await?.map(|r| r.path),
    })
}

/// Types a browser may show in its own window. Everything else is sent as a download, so a
/// file on the share can never run as a page of this site.
const SHOWN: [&str; 7] = [
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "image/avif",
    "application/pdf",
    "text/plain",
];

fn shown_inline(content_type: &str) -> bool {
    let base = content_type.split(';').next().unwrap_or_default().trim();
    SHOWN.contains(&base) || base.starts_with("video/") || base.starts_with("audio/")
}

/// The file at `relative` below `root`, after following links: None when it isn't there, isn't
/// a plain file, or turns out to be outside the root.
pub async fn locate(root: &str, relative: &str) -> Option<PathBuf> {
    let root = tokio::fs::canonicalize(root).await.ok()?;
    let file = tokio::fs::canonicalize(root.join(relative)).await.ok()?;
    if !file.starts_with(&root) || !tokio::fs::metadata(&file).await.ok()?.is_file() {
        return None;
    }
    Some(file)
}

/// Sends the file at `relative` below the file root in answer to `request` (ranges and
/// caching headers work, so video can seek). The caller has checked access already.
pub async fn send(
    conn: &mut PgConnection,
    relative: &str,
    request: Request,
) -> Result<Response, AppError> {
    let Some(root) = root(conn).await? else {
        return Ok(missing(
            "No file root is set. An admin sets it under Settings.",
        ));
    };
    let Some(file) = locate(&root.path, relative).await else {
        return Ok(missing(&format!(
            "There is no file at {relative} in the file root ({}).",
            root.path
        )));
    };
    let mut response = ServeFile::new(&file)
        .oneshot(request)
        .await
        .map_err(|_| AppError::Internal)?
        .map(Body::new);
    let headers = response.headers_mut();
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let inline = shown_inline(&content_type);
    if !inline {
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/octet-stream"),
        );
    }
    let disposition = format!(
        "{}; filename*=UTF-8''{}",
        if inline { "inline" } else { "attachment" },
        encode_name(&file_name(&file))
    );
    if let Ok(value) = HeaderValue::from_str(&disposition) {
        headers.insert(header::CONTENT_DISPOSITION, value);
    }
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("private"));
    Ok(response)
}

fn missing(message: &str) -> Response {
    (StatusCode::NOT_FOUND, message.to_string()).into_response()
}

fn file_name(file: &Path) -> String {
    file.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".into())
}

/// RFC 5987 encoding for a file name in Content-Disposition.
fn encode_name(name: &str) -> String {
    name.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roots_lose_trailing_slashes() {
        assert_eq!(tidy_root(" /srv/media/ "), Some("/srv/media".into()));
        assert_eq!(tidy_root("/"), Some("/".into()));
        assert_eq!(tidy_root("  "), None);
        assert_eq!(tidy_root("\\\\nas\\media"), Some("//nas/media".into()));
    }

    #[test]
    fn paths_are_made_relative_to_the_root() {
        let root = Some("/srv/media");
        let t = |s: &str| tidy(Some(s.into()), root);
        assert_eq!(t("Music/intro.wav"), Some("Music/intro.wav".into()));
        assert_eq!(
            t("/srv/media/Music/intro.wav"),
            Some("Music/intro.wav".into())
        );
        assert_eq!(t("Music\\intro.wav"), Some("Music/intro.wav".into()));
        assert_eq!(t("./Music/intro.wav"), Some("Music/intro.wav".into()));
        // Left for the database to refuse.
        assert_eq!(t("/home/x/intro.wav"), Some("/home/x/intro.wav".into()));
        assert_eq!(t("/srv/mediaX/a"), Some("/srv/mediaX/a".into()));
        assert_eq!(t("  "), None);
        assert_eq!(tidy(None, root), None);
        assert_eq!(tidy(Some("/a/b".into()), Some("/")), Some("a/b".into()));
    }

    #[test]
    fn only_safe_types_open_in_the_browser() {
        assert!(shown_inline("image/png"));
        assert!(shown_inline("video/mp4"));
        assert!(shown_inline("text/plain; charset=utf-8"));
        assert!(!shown_inline("text/html"));
        assert!(!shown_inline("image/svg+xml"));
        assert!(!shown_inline("application/octet-stream"));
    }

    #[test]
    fn local_paths_follow_the_computer() {
        assert_eq!(
            local_path("/Volumes/Media", "Music/a b.wav"),
            "/Volumes/Media/Music/a b.wav"
        );
        assert_eq!(
            local_path("/Volumes/Media/", "a.wav"),
            "/Volumes/Media/a.wav"
        );
        assert_eq!(
            local_path("Z:\\Media", "Music/a.wav"),
            "Z:\\Media\\Music\\a.wav"
        );
        assert_eq!(local_path("Z:", "Music/a.wav"), "Z:\\Music\\a.wav");
        assert_eq!(
            local_path("\\\\nas\\media\\", "a.wav"),
            "\\\\nas\\media\\a.wav"
        );
        assert_eq!(local_path("/", "a.wav"), "/a.wav");
    }

    #[test]
    fn names_are_encoded() {
        assert_eq!(encode_name("a b\"é.png"), "a%20b%22%C3%A9.png");
    }

    #[tokio::test]
    async fn files_outside_the_root_are_refused() {
        let base = std::env::temp_dir().join(format!("mcm-files-{}", uuid::Uuid::new_v4()));
        let root = base.join("root");
        std::fs::create_dir_all(root.join("Music")).unwrap();
        std::fs::write(root.join("Music/intro.wav"), b"x").unwrap();
        std::fs::write(base.join("secret.txt"), b"x").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(base.join("secret.txt"), root.join("link.txt")).unwrap();
        let r = root.to_str().unwrap();
        assert!(locate(r, "Music/intro.wav").await.is_some());
        assert!(locate(r, "Music").await.is_none(), "a folder is not a file");
        assert!(locate(r, "missing.wav").await.is_none());
        assert!(locate(r, "../secret.txt").await.is_none());
        #[cfg(unix)]
        assert!(locate(r, "link.txt").await.is_none());
        std::fs::remove_dir_all(&base).unwrap();
    }
}

// ===== Where the share is on my computer =====

const MY_PATH: &str = "/account/file-folder";

pub fn routes() -> axum::Router<crate::AppState> {
    axum::Router::new().route(MY_PATH, axum::routing::get(my_folder).post(save_my_folder))
}

#[derive(askama::Template)]
#[template(path = "account_file_folder.html")]
struct MyFolderPage {
    csrf_token: String,
    folder: String,
    server_root: Option<String>,
    notice: Option<&'static str>,
    error: Option<&'static str>,
}

#[derive(serde::Deserialize)]
struct MyFolderQuery {
    saved: Option<String>,
}

#[derive(serde::Deserialize)]
struct MyFolderForm {
    csrf_token: String,
    #[serde(default)]
    folder: String,
}

async fn my_folder_page(
    state: &crate::AppState,
    session: &tower_sessions::Session,
    user_id: uuid::Uuid,
    typed: Option<String>,
    notice: Option<&'static str>,
    error: Option<&'static str>,
) -> Result<Response, AppError> {
    let mut conn = state.pool.acquire().await?;
    let own = sqlx::query_scalar!("SELECT local_file_root FROM users WHERE pkid = $1", user_id)
        .fetch_one(&mut *conn)
        .await?;
    crate::error::render(MyFolderPage {
        csrf_token: crate::csrf::token(session).await?,
        folder: typed.unwrap_or_else(|| own.unwrap_or_default()),
        server_root: root(&mut conn).await?.map(|r| r.path),
        notice,
        error,
    })
}

async fn my_folder(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
    signed_in: crate::auth::SignedIn,
    session: tower_sessions::Session,
    axum::extract::Query(query): axum::extract::Query<MyFolderQuery>,
) -> Result<Response, AppError> {
    let notice = query.saved.is_some().then_some("Saved.");
    my_folder_page(&state, &session, signed_in.user.pkid, None, notice, None).await
}

/// Everyone may set their own; it changes nothing but the paths they are shown.
async fn save_my_folder(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
    signed_in: crate::auth::SignedIn,
    session: tower_sessions::Session,
    meta: crate::audit::RequestMeta,
    axum::Form(form): axum::Form<MyFolderForm>,
) -> Result<Response, AppError> {
    use crate::crud::write::{self, Need};
    let mut tx = write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        &form.csrf_token,
        Need::OwnList { may_open: true },
    )
    .await?;
    let typed = form.folder.trim();
    let saved = sqlx::query!(
        "UPDATE users SET local_file_root = $2 WHERE pkid = $1",
        signed_in.user.pkid,
        (!typed.is_empty()).then_some(typed)
    )
    .execute(&mut *tx)
    .await;
    if let Err(err) = saved {
        drop(tx);
        if write::refusal_message(&err, |_| None).is_none() {
            return Err(err.into());
        }
        return my_folder_page(
            &state,
            &session,
            signed_in.user.pkid,
            Some(form.folder),
            None,
            Some("That's too long, or has characters a folder can't have."),
        )
        .await;
    }
    tx.commit().await?;
    Ok(axum::response::Redirect::to(&format!("{MY_PATH}?saved=1")).into_response())
}
