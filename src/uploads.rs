//! Uploads from the browser, mostly a phone: a picture or video someone just took, saved onto
//! the NAS below the file root. The file streams straight to disk, never held in memory, and
//! is first written under a hidden name (the scanner skips hidden files) and given its real
//! name and place only once it is complete. A file already on the NAS is never overwritten: a clash
//! gets `-2`, `-3`… on its name. The record's new path is saved in an audit transaction by the
//! caller, so the audit log shows who uploaded what.
//!
//! An upload form sends `csrf_token` first, then any text fields, then `file`, so the token
//! is checked before anything is written. The file waits in a hidden `.uploads` folder at the
//! top of the file root until the caller knows where it goes (a form's fields can decide). The size limit is `UPLOAD_LIMIT_MB` (default 4096, 4 GB).

use std::path::{Path, PathBuf};

use std::collections::HashMap;

use axum::extract::{multipart::Field, Multipart};
use tokio::io::AsyncWriteExt;
use tower_sessions::Session;
use uuid::Uuid;

use crate::{csrf, error::AppError};

/// The environment variable that sets the largest upload, in megabytes.
pub const LIMIT_VAR: &str = "UPLOAD_LIMIT_MB";
const DEFAULT_LIMIT_MB: u64 = 4096;

/// The largest upload, in bytes.
pub fn limit() -> u64 {
    std::env::var(LIMIT_VAR)
        .ok()
        .and_then(|mb| mb.trim().parse::<u64>().ok())
        .filter(|mb| *mb > 0)
        .unwrap_or(DEFAULT_LIMIT_MB)
        .saturating_mul(1024 * 1024)
}

/// Picture types a thumbnail may be (the database checks the same list).
pub const PICTURES: [&str; 6] = ["png", "jpg", "jpeg", "gif", "webp", "avif"];

/// Whether `name` ends in one of `extensions` (any case).
pub fn has_extension(name: &str, extensions: &[&str]) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| extensions.iter().any(|e| ext.eq_ignore_ascii_case(e)))
}

/// The folder a file at `relative` is in, "" for the top of the file root.
pub fn folder_of(relative: &str) -> &str {
    relative.rsplit_once('/').map_or("", |(folder, _)| folder)
}

/// A file name the NAS and the database will both take, from the name the browser sent:
/// only its last part, letters, digits, spaces, `-`, `_` and `.`, no leading dot, at most
/// 120 characters (the extension kept).
pub fn safe_name(sent: &str) -> String {
    let last = sent.rsplit(['/', '\\']).next().unwrap_or_default();
    let cleaned: String = last
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let cleaned = cleaned.trim_matches(|c| c == ' ' || c == '.').to_string();
    let (stem, ext) = split(&cleaned);
    let stem: String = stem.chars().take(100).collect();
    let ext: String = ext.chars().take(19).collect();
    let stem = stem.trim_end_matches(' ');
    let stem = if stem.is_empty() { "upload" } else { stem };
    if ext.is_empty() {
        stem.to_string()
    } else {
        format!("{stem}.{ext}")
    }
}

/// `name` split at its last dot: ("clip", "mp4"), or ("clip", "") with none.
fn split(name: &str) -> (&str, &str) {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, ext),
        _ => (name, ""),
    }
}

/// The `n`th name to try for `name`: itself, then `stem-2.ext`, `stem-3.ext`…
fn candidate(name: &str, n: u32) -> String {
    if n == 1 {
        return name.to_string();
    }
    match split(name) {
        (stem, "") => format!("{stem}-{n}"),
        (stem, ext) => format!("{stem}-{n}.{ext}"),
    }
}

/// The hidden folder at the top of the file root where uploads are written until they are
/// complete and their place is known (the scanner skips hidden folders).
const STAGING: &str = ".uploads";

/// The longest text field an upload form may carry, in bytes.
const MAX_TEXT: usize = 64 * 1024;

/// A finished upload waiting in the staging folder, with the form's other fields. Dropping it
/// without [`Received::place`] removes the staged file, so a refused form leaves nothing.
pub struct Received {
    /// The form's text fields, apart from the CSRF token.
    pub fields: HashMap<String, String>,
    /// The browser's file name, made safe ([`safe_name`]).
    pub name: String,
    temp: PathBuf,
}

impl Received {
    /// Where the finished file waits, to read it before it is placed.
    pub fn staged(&self) -> &Path {
        &self.temp
    }

    /// A new hidden name beside the staged file, for a file made from it (a re-encode).
    pub fn sibling(&self) -> PathBuf {
        self.temp.with_file_name(format!("{}.part", Uuid::new_v4()))
    }

    /// Puts `made` (a file made from this one, at a [`Received::sibling`] name) in its place
    /// under the name `name`; the file as sent is removed.
    pub fn replace(&mut self, made: PathBuf, name: &str) {
        let _ = std::fs::remove_file(&self.temp);
        self.temp = made;
        self.name = safe_name(name);
    }

    /// The name with its extension swapped for `extension` (no dot): "clip.MOV" to "clip.mp4".
    pub fn renamed(&self, extension: &str) -> String {
        format!("{}.{extension}", split(&self.name).0)
    }

    /// The extension of the sent file, lower case, with its dot (".jpg"), or "".
    pub fn extension(&self) -> String {
        match split(&self.name) {
            (_, "") => String::new(),
            (_, ext) => format!(".{}", ext.to_lowercase()),
        }
    }

    /// Puts the file in `folder` below `root` as `name` (or the first free `name-2`…), never
    /// over a file that is there, and returns its path below the root. Ok(Err) is a message
    /// for the person.
    pub async fn place(
        self,
        root: &str,
        folder: &str,
        name: &str,
    ) -> Result<Result<String, String>, AppError> {
        let Some(dir) = make_folder(root, folder).await else {
            return Ok(Err(format!(
                "The folder {folder} can't be made in the file root ({root}). Check that the \
                 NAS is mounted there and the server may write to it."
            )));
        };
        let file = place(&self.temp, &dir, &safe_name(name))
            .await
            .ok_or(AppError::Internal)?;
        Ok(Ok(if folder.is_empty() {
            file
        } else {
            format!("{folder}/{file}")
        }))
    }
}

impl Drop for Received {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.temp);
    }
}

/// Reads an upload form: `csrf_token` first (checked before anything is written; wrong is a
/// 403), then text fields, then `file`, streamed into the staging folder below `root`. Ok(Err)
/// is a message for the person: no file, an empty one, one over the limit, or one `check`
/// refuses by its cleaned name before anything is written.
pub async fn receive(
    form: Multipart,
    session: &Session,
    root: &str,
    check: impl Fn(&str) -> Option<String>,
) -> Result<Result<Received, String>, AppError> {
    Ok(receive_up_to(form, session, root, check, 1)
        .await?
        .map(|mut all| all.remove(0)))
}

/// Like [`receive`], for a form whose `file` input takes several files (`multiple`): every file
/// sent, each with a copy of the form's fields, at most [`MAX_FILES`]. Refused as a whole when
/// any one is, so nothing is placed.
pub async fn receive_all(
    form: Multipart,
    session: &Session,
    root: &str,
    check: impl Fn(&str) -> Option<String>,
) -> Result<Result<Vec<Received>, String>, AppError> {
    receive_up_to(form, session, root, check, MAX_FILES).await
}

/// The most files one upload may carry.
pub const MAX_FILES: usize = 50;

async fn receive_up_to(
    mut form: Multipart,
    session: &Session,
    root: &str,
    check: impl Fn(&str) -> Option<String>,
    most: usize,
) -> Result<Result<Vec<Received>, String>, AppError> {
    let token = match form.next_field().await {
        Ok(Some(field)) if field.name() == Some("csrf_token") => text_of(field).await?,
        _ => return Err(AppError::Forbidden),
    };
    csrf::verify(session, &token).await?;
    let mut fields = HashMap::new();
    let mut received = Vec::new();
    while let Some(mut field) = form.next_field().await.map_err(|_| AppError::BadRequest)? {
        let field_name = field.name().unwrap_or_default().to_string();
        if field_name != "file" {
            let value = text_of(field).await?;
            fields.insert(field_name, value);
            continue;
        }
        let sent = field.file_name().unwrap_or_default().to_string();
        if sent.trim().is_empty() {
            continue;
        }
        if received.len() >= most {
            if most == 1 {
                continue;
            }
            return Ok(Err(format!("Send at most {most} files at once.")));
        }
        let name = safe_name(&sent);
        if let Some(message) = check(&name) {
            return Ok(Err(message));
        }
        let Some(dir) = make_folder(root, STAGING).await else {
            return Ok(Err(format!(
                "Nothing can be written in the file root ({root}). Check that the NAS is \
                 mounted there and the server may write to it."
            )));
        };
        let staged = Received {
            fields: HashMap::new(),
            name,
            temp: dir.join(format!("{}.part", Uuid::new_v4())),
        };
        match write(&mut field, &staged.temp).await? {
            Ok(()) => received.push(staged),
            Err(message) => return Ok(Err(message)),
        }
    }
    if received.is_empty() {
        return Ok(Err("Pick a file to upload.".into()));
    }
    for staged in &mut received {
        staged.fields = fields.clone();
    }
    Ok(Ok(received))
}

/// A text field, refused when it is longer than any form needs.
async fn text_of(mut field: Field<'_>) -> Result<String, AppError> {
    let mut bytes = Vec::new();
    while let Some(chunk) = field.chunk().await.map_err(|_| AppError::BadRequest)? {
        bytes.extend_from_slice(&chunk);
        if bytes.len() > MAX_TEXT {
            return Err(AppError::BadRequest);
        }
    }
    String::from_utf8(bytes).map_err(|_| AppError::BadRequest)
}

/// Streams the file part to `temp`, chunk by chunk. Ok(Err) when it is empty or over the
/// limit; nothing is left behind then.
async fn write(field: &mut Field<'_>, temp: &Path) -> Result<Result<(), String>, AppError> {
    let mut out = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(temp)
        .await
        .map_err(|err| {
            tracing::warn!("upload: can't write {}: {err}", temp.display());
            AppError::Internal
        })?;
    let max = limit();
    let mut size: u64 = 0;
    let written: Result<Result<(), String>, AppError> = async {
        while let Some(chunk) = field.chunk().await.map_err(|_| AppError::BadRequest)? {
            size += chunk.len() as u64;
            if size > max {
                return Ok(Err(format!(
                    "That file is over the {} MB upload limit.",
                    max / (1024 * 1024)
                )));
            }
            out.write_all(&chunk)
                .await
                .map_err(|_| AppError::Internal)?;
        }
        out.flush().await.map_err(|_| AppError::Internal)?;
        out.sync_all().await.map_err(|_| AppError::Internal)?;
        if size == 0 {
            return Ok(Err("That file is empty.".to_string()));
        }
        Ok(Ok(()))
    }
    .await;
    drop(out);
    if !matches!(written, Ok(Ok(()))) {
        let _ = tokio::fs::remove_file(temp).await;
    }
    written
}

/// `root/folder`, made a step at a time where needed, when every step really is inside the
/// root (after links): a link out of the root is never followed to make a folder.
pub(crate) async fn make_folder(root: &str, folder: &str) -> Option<PathBuf> {
    let root = tokio::fs::canonicalize(root).await.ok()?;
    let mut dir = root.clone();
    for part in folder.split('/').filter(|p| !p.is_empty()) {
        if part == "." || part == ".." {
            return None;
        }
        dir = dir.join(part);
        match tokio::fs::create_dir(&dir).await {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(_) => return None,
        }
        dir = tokio::fs::canonicalize(&dir).await.ok()?;
        if !dir.starts_with(&root) || !tokio::fs::metadata(&dir).await.ok()?.is_dir() {
            return None;
        }
    }
    Some(dir)
}

/// Gives the finished `temp` the first free name for `name` in `dir`, never replacing a file
/// that is there. A hard link fails when the name is taken; on shares without hard links it
/// falls back to a rename after checking the name is free. Returns the name used.
async fn place(temp: &Path, dir: &Path, name: &str) -> Option<String> {
    for n in 1..=1000 {
        let try_name = candidate(name, n);
        let target = dir.join(&try_name);
        match tokio::fs::hard_link(temp, &target).await {
            Ok(()) => return Some(try_name),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => {
                if tokio::fs::try_exists(&target).await.unwrap_or(true) {
                    continue;
                }
                return tokio::fs::rename(temp, &target)
                    .await
                    .ok()
                    .map(|()| try_name);
            }
        }
    }
    None
}

/// Takes back a file this request just placed, when its record then refused the path. Only
/// ever called on a file the same request wrote.
/// Moves the file at `from` (below `root`) into `folder` (below `root`, made if need be) under
/// its own name, or the first free `name-2`…, never over a file that is there. Returns its new
/// path below the root; None when it isn't there, is outside the root, or can't be moved.
pub async fn move_into(root: &str, from: &str, folder: &str) -> Option<String> {
    move_as(root, from, folder, None).await
}

/// [`move_into`], under the name `name` (or the first free `name-2`…) when one is given.
pub async fn move_as(root: &str, from: &str, folder: &str, name: Option<&str>) -> Option<String> {
    let file = crate::files::locate(root, from).await?;
    let name = match name {
        Some(name) => name.to_string(),
        None => file.file_name()?.to_str()?.to_string(),
    };
    let dir = make_folder(root, folder).await?;
    let placed = place(&file, &dir, &name).await?;
    // A hard link leaves the file where it was too; a rename has already moved it.
    if tokio::fs::try_exists(&file).await.unwrap_or(false) {
        let _ = tokio::fs::remove_file(&file).await;
    }
    Some(if folder.is_empty() {
        placed
    } else {
        format!("{folder}/{placed}")
    })
}

pub async fn discard_new(root: &str, relative: &str) {
    let _ = tokio::fs::remove_file(Path::new(root).join(relative)).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_made_safe() {
        assert_eq!(safe_name("IMG_1234.JPG"), "IMG_1234.JPG");
        assert_eq!(safe_name("C:\\Users\\me\\clip one.mp4"), "clip one.mp4");
        assert_eq!(safe_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_name(".hidden"), "hidden");
        assert_eq!(safe_name("a<b>:c?.png"), "a_b__c_.png");
        assert_eq!(safe_name("..."), "upload");
        assert_eq!(safe_name("été.mov"), "été.mov");
        assert_eq!(safe_name("bad\u{0}\nname.txt"), "bad__name.txt");
        let long = format!("{}.mp4", "x".repeat(300));
        assert_eq!(safe_name(&long), format!("{}.mp4", "x".repeat(100)));
    }

    #[test]
    fn clashes_get_numbers() {
        assert_eq!(candidate("clip.mp4", 1), "clip.mp4");
        assert_eq!(candidate("clip.mp4", 2), "clip-2.mp4");
        assert_eq!(candidate("notes", 3), "notes-3");
    }

    #[test]
    fn folders_and_extensions() {
        assert_eq!(folder_of("a/b/c.png"), "a/b");
        assert_eq!(folder_of("c.png"), "");
        assert!(has_extension("x.JPEG", &PICTURES));
        assert!(!has_extension("x.heic", &PICTURES));
        assert!(!has_extension("png", &PICTURES));
    }

    #[tokio::test]
    async fn placing_never_replaces_a_file() {
        let base = std::env::temp_dir().join(format!("mcm-up-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(base.join("clip.mp4"), b"old").unwrap();
        let temp = base.join(".upload-x.part");
        std::fs::write(&temp, b"new").unwrap();
        let name = place(&temp, &base, "clip.mp4").await.unwrap();
        assert_eq!(name, "clip-2.mp4");
        assert_eq!(std::fs::read(base.join("clip.mp4")).unwrap(), b"old");
        assert_eq!(std::fs::read(base.join("clip-2.mp4")).unwrap(), b"new");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[tokio::test]
    async fn folders_outside_the_root_are_refused() {
        let base = std::env::temp_dir().join(format!("mcm-up-{}", Uuid::new_v4()));
        let root = base.join("root");
        std::fs::create_dir_all(&root).unwrap();
        let r = root.to_str().unwrap();
        assert!(make_folder(r, "cal/inbox").await.is_some());
        assert!(root.join("cal/inbox").is_dir());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&base, root.join("out")).unwrap();
            assert!(make_folder(r, "out/x").await.is_none());
            assert!(!base.join("x").exists(), "nothing made outside the root");
        }
        std::fs::remove_dir_all(&base).unwrap();
    }
}
