//! Uploads from the browser, mostly a phone: a picture or video someone just took, saved onto
//! the NAS below the file root. The file streams straight to disk, never held in memory, and
//! is first written under a hidden name (the scanner skips hidden files) and given its real
//! name only once it is complete. A file already on the NAS is never overwritten: a clash
//! gets `-2`, `-3`… on its name. The record's new path is saved in an audit transaction by the
//! caller, so the audit log shows who uploaded what.
//!
//! An upload form sends `csrf_token` first and then `file`, so the token is checked before
//! anything is written. The size limit is `UPLOAD_LIMIT_MB` (default 4096, 4 GB).

use std::path::{Path, PathBuf};

use axum::extract::Multipart;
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

/// Reads an upload form into `folder` below `root` and returns the new file's path below the
/// root, or a message for the person (Ok(Err)) when it can't be taken. `check` may refuse the
/// file by its cleaned name before anything is written. A wrong CSRF token is a 403.
pub async fn receive(
    mut form: Multipart,
    session: &Session,
    root: &str,
    folder: &str,
    check: impl Fn(&str) -> Option<String>,
) -> Result<Result<String, String>, AppError> {
    let token = match form.next_field().await {
        Ok(Some(field)) if field.name() == Some("csrf_token") => {
            field.text().await.map_err(|_| AppError::BadRequest)?
        }
        _ => return Err(AppError::Forbidden),
    };
    csrf::verify(session, &token).await?;
    let mut field = match form.next_field().await {
        Ok(Some(field)) if field.name() == Some("file") => field,
        Ok(_) => return Ok(Err("Pick a file to upload.".into())),
        Err(_) => return Err(AppError::BadRequest),
    };
    let sent = field.file_name().unwrap_or_default().to_string();
    if sent.trim().is_empty() {
        return Ok(Err("Pick a file to upload.".into()));
    }
    let name = safe_name(&sent);
    if let Some(message) = check(&name) {
        return Ok(Err(message));
    }
    let Some(dir) = make_folder(root, folder).await else {
        return Ok(Err(format!(
            "The folder {folder} can't be made in the file root ({root}). Check that the NAS \
             is mounted there and the server may write to it."
        )));
    };

    // Into a hidden file first, so nobody (and no scan) sees half a file.
    let temp = dir.join(format!(".upload-{}.part", Uuid::new_v4()));
    let mut out = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .await
        .map_err(|err| {
            tracing::warn!("upload: can't write in {}: {err}", dir.display());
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
        Ok(Ok(()))
    }
    .await;
    drop(out);
    let refused = match written {
        Ok(Ok(())) if size > 0 => None,
        Ok(Ok(())) => Some(Ok("That file is empty.".to_string())),
        Ok(Err(message)) => Some(Ok(message)),
        Err(err) => Some(Err(err)),
    };
    if let Some(refused) = refused {
        // Only our own unfinished hidden file goes.
        let _ = tokio::fs::remove_file(&temp).await;
        return refused.map(Err);
    }
    let placed = place(&temp, &dir, &name).await;
    let _ = tokio::fs::remove_file(&temp).await;
    let file = placed.ok_or(AppError::Internal)?;
    Ok(Ok(if folder.is_empty() {
        file
    } else {
        format!("{folder}/{file}")
    }))
}

/// `root/folder`, made a step at a time where needed, when every step really is inside the
/// root (after links): a link out of the root is never followed to make a folder.
async fn make_folder(root: &str, folder: &str) -> Option<PathBuf> {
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
