//! `media-calendar.toml`: a small file the app keeps in every calendar, series, episode and
//! shoot folder on the NAS that is already there, saying what the folder holds: the record's
//! id and page, its current title, series, episode number, release and state
//! (`templates/folder_file.toml`). Folder names never change on their own (docs/nas-layout.md),
//! so once a video moves to another slot its folder's name is out of date; this file is not.
//! `rg -g media-calendar.toml "advent hope"` finds a folder from a shell.
//!
//! The file is rewritten every hour (after the file scan) and when a starter project is made,
//! only when what it says has changed. The app never makes a folder just for it, and never
//! touches a file of that name that it didn't write (one that doesn't start with [`MARK`]).
//! It is written whole to a hidden file first and then renamed, so nobody reads half of one.
//! The file scanner skips these files.

use std::path::{Path, PathBuf};

use askama::Template;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::{error::AppError, files};

/// The file's name, the same in every folder.
pub const NAME: &str = "media-calendar.toml";

/// How every file the app writes starts; a file that doesn't is someone else's and is left
/// alone.
pub const MARK: &str = "# What this folder holds, written by Media Calendar Manager.";

#[derive(Template)]
#[template(path = "folder_file.toml", escape = "none")]
struct FolderFile<'a> {
    /// In words, for the comments: "video".
    what: &'a str,
    /// The rest are TOML values, quoted already.
    kind: String,
    id: String,
    page: String,
    entries: Vec<(&'static str, String)>,
}

/// One folder's file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    /// Below the file root.
    pub folder: String,
    pub text: String,
}

/// `text` as a TOML string: in double quotes, with `"`, `\` and control characters escaped.
pub fn quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Builds one file. `entries` are (key, value) pairs; values are quoted here, except those
/// that are numbers or booleans already.
fn render(
    what: &str,
    kind: &str,
    id: Uuid,
    page: &str,
    entries: Vec<(&'static str, Value)>,
) -> String {
    let file = FolderFile {
        what,
        kind: quoted(kind),
        id: quoted(&id.to_string()),
        page: quoted(&format!("{page}/{id}")),
        entries: entries
            .into_iter()
            .filter_map(|(k, v)| v.toml().map(|v| (k, v)))
            .collect(),
    };
    let mut text = file.render().unwrap_or_default();
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text
}

/// A value for one line; [`Value::None`] leaves the line out.
enum Value {
    Text(String),
    Number(i64),
    Yes,
    None,
}

impl Value {
    fn text(t: Option<String>) -> Value {
        t.map_or(Value::None, Value::Text)
    }

    fn toml(self) -> Option<String> {
        match self {
            Value::Text(t) => Some(quoted(&t)),
            Value::Number(n) => Some(n.to_string()),
            Value::Yes => Some("true".to_string()),
            Value::None => None,
        }
    }
}

fn archived(is: bool) -> Value {
    if is {
        Value::Yes
    } else {
        Value::None
    }
}

/// `project_path` as seen from `folder`: the file name when the project is in it.
fn inside(path: Option<String>, folder: &str) -> Option<String> {
    path.map(|p| match p.strip_prefix(&format!("{folder}/")) {
        Some(rest) => rest.to_string(),
        None => p,
    })
}

/// The files for every folder the database knows, or with `video`, only for that video, its
/// shoots, its series and its calendar. Archived rows are included and say so.
pub async fn notes(conn: &mut PgConnection, video: Option<Uuid>) -> Result<Vec<Note>, sqlx::Error> {
    let mut out = Vec::new();

    for r in sqlx::query!(
        r#"SELECT c.pkid, c.name, c.folder_path AS "folder!", c.archived_at IS NOT NULL AS "archived!"
             FROM calendars c
            WHERE c.folder_path IS NOT NULL
              AND ($1::uuid IS NULL OR c.pkid = (SELECT calendar_id FROM videos WHERE pkid = $1))"#,
        video
    )
    .fetch_all(&mut *conn)
    .await?
    {
        let text = render(
            "calendar",
            "calendar",
            r.pkid,
            "/admin/calendars",
            vec![
                ("name", Value::Text(r.name)),
                ("folder", Value::Text(r.folder.clone())),
                ("archived", archived(r.archived)),
            ],
        );
        out.push(Note {
            folder: r.folder,
            text,
        });
    }

    for r in sqlx::query!(
        r#"SELECT s.pkid, s.title, c.name AS calendar, tz.code AS zone,
                  s.folder_path AS "folder!", s.archived_at IS NOT NULL AS "archived!"
             FROM series s
             JOIN calendars c ON c.pkid = s.calendar_id
             JOIN time_zones tz ON tz.pkid = s.time_zone_id
            WHERE s.folder_path IS NOT NULL
              AND ($1::uuid IS NULL OR s.pkid = (SELECT series_id FROM videos WHERE pkid = $1))"#,
        video
    )
    .fetch_all(&mut *conn)
    .await?
    {
        let text = render(
            "series",
            "series",
            r.pkid,
            "/series",
            vec![
                ("title", Value::Text(r.title)),
                ("calendar", Value::Text(r.calendar)),
                ("time_zone", Value::Text(r.zone)),
                ("folder", Value::Text(r.folder.clone())),
                ("archived", archived(r.archived)),
            ],
        );
        out.push(Note {
            folder: r.folder,
            text,
        });
    }

    for r in sqlx::query!(
        r#"SELECT v.pkid, v.working_title, v.episode_number, s.title AS series,
                  c.name AS calendar, f.label AS format, ws.label AS state,
                  to_char(v.release_local, 'YYYY-MM-DD HH24:MI') || ' ' || tz.code AS "release!",
                  v.project_path, v.folder_path AS "folder!",
                  v.archived_at IS NOT NULL AS "archived!"
             FROM videos v
             JOIN series s ON s.pkid = v.series_id
             JOIN calendars c ON c.pkid = v.calendar_id
             JOIN time_zones tz ON tz.pkid = s.time_zone_id
             JOIN video_formats f ON f.pkid = v.format_id
             JOIN workflow_states ws ON ws.pkid = v.state_id
            WHERE v.folder_path IS NOT NULL AND ($1::uuid IS NULL OR v.pkid = $1)"#,
        video
    )
    .fetch_all(&mut *conn)
    .await?
    {
        let text = render(
            "video",
            "video",
            r.pkid,
            "/videos",
            vec![
                ("title", Value::Text(r.working_title)),
                ("series", Value::Text(r.series)),
                ("calendar", Value::Text(r.calendar)),
                (
                    "episode",
                    r.episode_number
                        .map_or(Value::None, |n| Value::Number(n.into())),
                ),
                ("release", Value::Text(r.release)),
                ("format", Value::Text(r.format)),
                ("state", Value::Text(r.state)),
                ("project", Value::text(inside(r.project_path, &r.folder))),
                ("folder", Value::Text(r.folder.clone())),
                ("archived", archived(r.archived)),
            ],
        );
        out.push(Note {
            folder: r.folder,
            text,
        });
    }

    for r in sqlx::query!(
        r#"SELECT a.pkid, a.name, a.location, v.working_title AS video, v.episode_number,
                  s.title AS series,
                  to_char(a.starts_at AT TIME ZONE tz.code, 'YYYY-MM-DD HH24:MI') || ' ' || tz.code
                      AS "starts!",
                  a.folder_path AS "folder!", a.archived_at IS NOT NULL AS "archived!"
             FROM appointments a
             JOIN videos v ON v.pkid = a.video_id
             JOIN series s ON s.pkid = v.series_id
             JOIN time_zones tz ON tz.pkid = s.time_zone_id
            WHERE a.folder_path IS NOT NULL AND ($1::uuid IS NULL OR a.video_id = $1)"#,
        video
    )
    .fetch_all(&mut *conn)
    .await?
    {
        let text = render(
            "shoot",
            "shoot",
            r.pkid,
            "/appointments",
            vec![
                ("name", Value::Text(r.name)),
                ("starts", Value::Text(r.starts)),
                ("location", Value::text(r.location)),
                ("video", Value::Text(r.video)),
                (
                    "episode",
                    r.episode_number
                        .map_or(Value::None, |n| Value::Number(n.into())),
                ),
                ("series", Value::Text(r.series)),
                ("folder", Value::Text(r.folder.clone())),
                ("archived", archived(r.archived)),
            ],
        );
        out.push(Note {
            folder: r.folder,
            text,
        });
    }
    Ok(out)
}

/// What one pass did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Written {
    /// Files made or brought up to date.
    pub written: usize,
    /// Folders not on the NAS yet, or holding a file of that name the app didn't write.
    pub skipped: usize,
}

/// Writes each note into its folder below `root` where it differs from what is there.
/// Blocking: run it off the async threads.
pub fn write(root: &Path, notes: &[Note]) -> Written {
    let mut done = Written::default();
    for note in notes {
        let dir = root.join(&note.folder);
        if !dir.is_dir() {
            done.skipped += 1;
            continue;
        }
        let target = dir.join(NAME);
        match std::fs::read_to_string(&target) {
            Ok(old) if old == note.text => continue,
            Ok(old) if !old.starts_with(MARK) => {
                done.skipped += 1;
                continue;
            }
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                tracing::warn!("can't read {}: {e}", target.display());
                done.skipped += 1;
                continue;
            }
            _ => {}
        }
        match replace(&dir, &target, &note.text) {
            Ok(()) => done.written += 1,
            Err(e) => {
                tracing::warn!("can't write {}: {e}", target.display());
                done.skipped += 1;
            }
        }
    }
    done
}

/// Writes `text` to a hidden file beside `target`, then renames it over `target`.
fn replace(dir: &Path, target: &PathBuf, text: &str) -> std::io::Result<()> {
    let tmp = dir.join(format!(".{NAME}.{}", Uuid::new_v4().simple()));
    let result = std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, target));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Brings the files up to date for every folder, or with `video`, for that video's folders.
/// Nothing when there is no file root.
pub async fn refresh(pool: &PgPool, video: Option<Uuid>) -> Result<Written, AppError> {
    let mut conn = pool.acquire().await?;
    let Some(root) = files::root(&mut conn).await? else {
        return Ok(Written::default());
    };
    refresh_with(&mut conn, &root.path, video).await
}

/// [`refresh`] on a connection the caller holds (inside its transaction, say), with the file
/// root it already has.
pub async fn refresh_with(
    conn: &mut PgConnection,
    root: &str,
    video: Option<Uuid>,
) -> Result<Written, AppError> {
    let notes = notes(conn, video).await?;
    let root = PathBuf::from(root);
    tokio::task::spawn_blocking(move || write(&root, &notes))
        .await
        .map_err(|_| AppError::Internal)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_for_toml() {
        assert_eq!(quoted(r#"Say "hi" \ bye"#), r#""Say \"hi\" \\ bye""#);
        assert_eq!(quoted("a\nb\u{7f}"), r#""a\nb\u007F""#);
        assert_eq!(quoted("Épisode spécial"), "\"Épisode spécial\"");
    }

    #[test]
    fn a_video_file_reads_as_toml_and_starts_with_the_mark() {
        let id = Uuid::nil();
        let text = render(
            "video",
            "video",
            id,
            "/videos",
            vec![
                ("title", Value::Text("Advent \"hope\"".into())),
                ("episode", Value::Number(12)),
                ("project", Value::None),
                ("archived", archived(false)),
            ],
        );
        assert!(text.starts_with(MARK), "{text}");
        let lines: Vec<&str> = text.lines().filter(|l| !l.starts_with('#')).collect();
        assert!(lines.contains(&"kind = \"video\""), "{text}");
        assert!(lines.contains(&"title = \"Advent \\\"hope\\\"\""), "{text}");
        assert!(lines.contains(&"episode = 12"), "{text}");
        assert!(
            lines.contains(&format!("page = \"/videos/{id}\"").as_str()),
            "{text}"
        );
        assert!(!text.contains("project ="), "{text}");
        assert!(!text.contains("archived ="), "{text}");
    }

    #[test]
    fn writes_only_into_folders_that_are_there_and_never_over_a_strangers_file() {
        let root = std::env::temp_dir().join(format!("mcm-notes-{}", Uuid::new_v4()));
        std::fs::create_dir_all(root.join("main/E1")).unwrap();
        std::fs::create_dir_all(root.join("main/E2")).unwrap();
        std::fs::write(root.join("main/E2").join(NAME), "mine = true\n").unwrap();
        let note = |folder: &str, text: &str| Note {
            folder: folder.into(),
            text: format!("{MARK}\n{text}\n"),
        };
        let notes = vec![
            note("main/E1", "a = 1"),
            note("main/E2", "a = 2"),
            note("main/E3", "a = 3"),
        ];
        let done = write(&root, &notes);
        assert_eq!(
            done,
            Written {
                written: 1,
                skipped: 2
            }
        );
        assert!(!root.join("main/E3").exists(), "no folder is made");
        assert_eq!(
            std::fs::read_to_string(root.join("main/E2").join(NAME)).unwrap(),
            "mine = true\n"
        );
        // The same again changes nothing; a change is written.
        assert_eq!(write(&root, &notes[..1]), Written::default());
        let changed = vec![note("main/E1", "a = 10")];
        assert_eq!(write(&root, &changed).written, 1);
        assert_eq!(
            std::fs::read_to_string(root.join("main/E1").join(NAME)).unwrap(),
            changed[0].text
        );
        // No temporary files are left behind.
        let left: Vec<_> = std::fs::read_dir(root.join("main/E1"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(left, vec![std::ffi::OsString::from(NAME)]);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
