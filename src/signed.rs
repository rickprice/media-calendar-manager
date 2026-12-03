//! Signed forms (talent releases and clearances): the signed copy is a file on the NAS,
//! uploaded from a phone or browser as a PDF or a photo, or a link, or both. Personal data, so
//! the files sit in `paperwork` folders and open only for people who may see the release.

use std::collections::HashMap;

use axum::extract::Multipart;
use sqlx::PgConnection;
use tower_sessions::Session;

use crate::{error::AppError, files, uploads};

/// What a signed copy may be: a PDF or a photo of the paper.
pub const KINDS: [&str; 9] = [
    "pdf", "jpg", "jpeg", "png", "heic", "heif", "webp", "gif", "avif",
];

/// The file picker's hint, so a phone offers its camera and photos as well as files.
pub const ACCEPT: &str = "application/pdf,image/*";

/// Refuses anything but a PDF or a picture, by its name.
pub fn pdf_or_picture(name: &str) -> Option<String> {
    (!uploads::has_extension(name, &KINDS))
        .then(|| "A signed copy must be a PDF or a photo (JPEG, PNG, HEIC…).".to_string())
}

/// A signed copy as a page shows it.
pub struct CopyView {
    /// The file on the NAS, below the file root.
    pub file_path: Option<String>,
    /// Its full path, to copy into a file manager.
    pub copy_path: Option<String>,
    /// "image" or "page" when a browser can show it (HEIC can't be).
    pub preview: Option<&'static str>,
    /// The link, when it is a web address (only http and https become links).
    pub web_link: Option<String>,
    /// A link that isn't a web address (an old path, a note), shown as text.
    pub other_link: Option<String>,
}

impl CopyView {
    pub fn is_empty(&self) -> bool {
        self.file_path.is_none() && self.web_link.is_none() && self.other_link.is_none()
    }
}

pub async fn copy_view(
    conn: &mut PgConnection,
    file_path: Option<String>,
    file_url: Option<String>,
) -> Result<CopyView, sqlx::Error> {
    let copy_path = match &file_path {
        Some(path) => files::root(conn)
            .await?
            .map(|root| files::full_path(&root.path, path)),
        None => None,
    };
    let (web_link, other_link) = match file_url {
        Some(url) if is_web(&url) => (Some(url), None),
        other => (None, other),
    };
    Ok(CopyView {
        preview: file_path
            .as_deref()
            .and_then(files::Preview::of)
            .map(files::Preview::name),
        file_path,
        copy_path,
        web_link,
        other_link,
    })
}

fn is_web(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://")
}

/// Takes a filing form's signed copy into `folder` below `root`, named `stem` plus its
/// extension, and gives back its path with the form's other fields. Ok(Err) is a message for
/// the person; nothing is kept then. A caller that then refuses the fields takes the file back
/// with [`uploads::discard_new`].
pub async fn take(
    form: Multipart,
    session: &Session,
    root: &str,
    folder: &str,
    stem: &str,
) -> Result<Result<(String, HashMap<String, String>), String>, AppError> {
    let received = match uploads::receive(form, session, root, pdf_or_picture).await? {
        Ok(received) => received,
        Err(message) => return Ok(Err(message)),
    };
    let fields = received.fields.clone();
    let name = format!("{stem}{}", received.extension());
    Ok(received
        .place(root, folder, &name)
        .await?
        .map(|path| (path, fields)))
}

/// A file name for a form signed today: `2026-12-03_release`.
pub fn stem_for_today(what: &str) -> String {
    format!("{}_{what}", chrono::Utc::now().format("%Y-%m-%d"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_pdfs_and_pictures() {
        assert!(pdf_or_picture("release.PDF").is_none());
        assert!(pdf_or_picture("IMG_0001.HEIC").is_none());
        assert!(pdf_or_picture("scan.jpg").is_none());
        assert!(pdf_or_picture("release.docx").is_some());
        assert!(pdf_or_picture("clip.mp4").is_some());
    }

    #[test]
    fn only_web_addresses_become_links() {
        assert!(is_web("https://drive.example/x"));
        assert!(is_web("HTTP://x"));
        assert!(!is_web("javascript:alert(1)"));
        assert!(!is_web("paperwork/jane.pdf"));
    }
}
