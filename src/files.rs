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

/// The full path of `relative` under the file root `root`. The share is mounted at the file
/// root's path on the server and on every computer, so this is the path to copy anywhere.
pub fn full_path(root: &str, relative: &str) -> String {
    format!("{}/{relative}", root.trim_end_matches('/'))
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

/// How a file can be previewed in a browser (on a phone too), from its name. None for
/// anything a browser can't show: those stay on the NAS and are never sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preview {
    Image,
    Video,
    Audio,
    /// Text and PDFs, opened in their own tab.
    Page,
}

impl Preview {
    pub fn of(relative: &str) -> Option<Preview> {
        let mime = mime_guess::from_path(relative).first()?;
        if !shown_inline(mime.essence_str()) {
            return None;
        }
        Some(match mime.type_().as_str() {
            "image" => Preview::Image,
            "video" => Preview::Video,
            "audio" => Preview::Audio,
            _ => Preview::Page,
        })
    }

    /// For templates: "image", "video", "audio" or "page".
    pub fn name(self) -> &'static str {
        match self {
            Preview::Image => "image",
            Preview::Video => "video",
            Preview::Audio => "audio",
            Preview::Page => "page",
        }
    }
}

/// Video a phone's browser can play. Pro camera files (MXF, AVCHD's MTS, Matroska, AVI) are
/// not on it: a browser can't play them, so they stay on the NAS rather than being sent, often
/// several gigabytes, to a player that only shows an error. Edit them in Kdenlive.
const PLAYABLE_VIDEO: [&str; 5] = [
    "video/mp4",
    "video/webm",
    "video/quicktime",
    "video/ogg",
    "video/x-m4v",
];

fn shown_inline(content_type: &str) -> bool {
    let base = content_type.split(';').next().unwrap_or_default().trim();
    SHOWN.contains(&base) || PLAYABLE_VIDEO.contains(&base) || base.starts_with("audio/")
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
    // Only what a browser can preview is sent. Everything else (editing projects, camera
    // originals, masters) stays on the NAS, to be opened there.
    if !shown_inline(&content_type) {
        return Ok((
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            format!(
                "A browser can't preview this kind of file. Open it from the NAS: {}",
                full_path(&root.path, relative)
            ),
        )
            .into_response());
    }
    let disposition = format!(
        "inline; filename*=UTF-8''{}",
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
        assert!(!shown_inline("application/mxf"));
        assert!(!shown_inline("video/vnd.dlna.mpeg-tts"));
        assert!(!shown_inline("video/x-matroska"));
    }

    #[test]
    fn previews_follow_the_file_type() {
        assert_eq!(Preview::of("a/clip.mp4"), Some(Preview::Video));
        assert_eq!(Preview::of("a/still.JPG"), Some(Preview::Image));
        assert_eq!(Preview::of("theme.wav"), Some(Preview::Audio));
        assert_eq!(Preview::of("notes.txt"), Some(Preview::Page));
        assert_eq!(Preview::of("release.pdf"), Some(Preview::Page));
        assert_eq!(Preview::of("logo.svg"), None);
        assert_eq!(Preview::of("show.kdenlive"), None);
        assert_eq!(Preview::of("page.html"), None);
        assert_eq!(Preview::of("A001C003.braw"), None);
        assert_eq!(Preview::of("XDROOT/Clip/C0001.MXF"), None);
        assert_eq!(Preview::of("CONTENTS/VIDEO/0001AB.mxf"), None);
        assert_eq!(Preview::of("PRIVATE/AVCHD/BDMV/STREAM/00000.MTS"), None);
        assert_eq!(Preview::of("a/clip.MOV"), Some(Preview::Video));
        assert_eq!(Preview::of("a/clip.webm"), Some(Preview::Video));
    }

    #[test]
    fn full_paths_join_the_root() {
        assert_eq!(
            full_path("/mnt/media", "Music/a b.wav"),
            "/mnt/media/Music/a b.wav"
        );
        assert_eq!(full_path("/mnt/media/", "a.wav"), "/mnt/media/a.wav");
        assert_eq!(full_path("/", "a.wav"), "/a.wav");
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
