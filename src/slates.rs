//! Shoot slates (docs/nas-layout.md, "Slates"): field-label labels made from a shoot and read
//! back out of its footage.
//!
//! **Making one.** "Slate" on a shoot's page shows the shoot's label as a QR code, to hold up in
//! front of each camera at the start of a take or to print, and links to field-label-tools' web
//! page (when an admin has said where it lives) with the same fields filled in, which shows the
//! code and plays them as timecode into a recorder. The fields are the calendar (client), the
//! video (project), the location, the shoot's slate number (id) and the shoot's name. Needs
//! View on Appointments for the shoot's calendar.
//!
//! **Reading them.** After every scan, the reader looks at each new find once, one file at a
//! time, off the request: a QR code in the first minutes of a video or in a photo (JPEG, PNG or
//! camera RAW), else the timecode in any sound channel of a video or sound file. What it reads
//! goes in `found_file_slates`; a file with no slate of its own follows the QR slate before it
//! in its folder, or across a camera card's numbered folders (DCIM/100CANON, 101CANON…), as
//! `found_file_shoots` works out. A find whose slate names a shoot on its own calendar then
//! guesses that shoot's video, and its asset, once added, belongs to that shoot. A find in an
//! `inbox/` folder can be moved into its shoot's folder from Found files ([`file_into_shoot`]).
//! Video and sound need `ffmpeg` and `ffprobe`; without them those files wait unread.

use std::{
    path::{Path as FsPath, PathBuf},
    time::Duration,
};

use askama::Template;
use axum::{
    extract::{Path, State},
    http::header,
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use chrono::{SecondsFormat, Utc};
use field_label::{
    link::Prefill,
    media::{self, video::ScanConfig},
    LabelPayload,
};
use sqlx::{PgConnection, PgPool};
use tokio::sync::Semaphore;
use tower_sessions::Session;
use uuid::Uuid;

use crate::{
    access::{Calendars, Permission, Scope, Screen},
    audit::{self, RequestMeta},
    auth::SignedIn,
    crud, csrf,
    error::{render, AppError},
    files,
    shoots::appointments::Appointments,
    uploads, AppState,
};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/appointments/{id}/slate", get(page))
        .route("/appointments/{id}/slate.svg", get(svg))
}

// ===== A shoot's slate =====

/// The built-in fields of a shoot's label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slate {
    /// The calendar: the brand the footage is for.
    pub client: String,
    /// The video the shoot is for.
    pub project: String,
    pub location: String,
    pub number: i64,
    /// The shoot.
    pub name: String,
}

impl Slate {
    /// Its label, stamped with the time it is shown.
    pub fn label(&self) -> LabelPayload {
        LabelPayload {
            client: self.client.clone(),
            project: self.project.clone(),
            location: self.location.clone(),
            id: u64::try_from(self.number).unwrap_or_default(),
            name: self.name.clone(),
            timestamp_utc: Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
            extra: Default::default(),
        }
    }

    /// A link to field-label-tools' web page at `page_url` with the fields filled in.
    pub fn link(&self, page_url: &str) -> String {
        Prefill {
            client: Some(self.client.clone()),
            project: Some(self.project.clone()),
            location: Some(self.location.clone()).filter(|l| !l.is_empty()),
            id: u64::try_from(self.number).ok(),
            name: Some(self.name.clone()),
        }
        .url(page_url)
    }
}

/// The slate of the shoot `id`, archived or not. None when there is no such shoot.
pub async fn slate_of(conn: &mut PgConnection, id: Uuid) -> Result<Option<Slate>, sqlx::Error> {
    Ok(sqlx::query!(
        r#"SELECT c.name AS client, v.working_title AS project,
                  coalesce(l.name, a.location, '') AS "location!", a.slate_number, a.name
             FROM appointments a
             JOIN calendars c ON c.pkid = a.calendar_id
             JOIN videos v ON v.pkid = a.video_id
             LEFT JOIN locations l ON l.pkid = a.location_id
            WHERE a.pkid = $1"#,
        id
    )
    .fetch_optional(conn)
    .await?
    .map(|r| Slate {
        client: r.client,
        project: r.project,
        location: r.location,
        number: r.slate_number,
        name: r.name,
    }))
}

/// Where the slate and timecode web page lives, when an admin has said.
pub async fn page_url(conn: &mut PgConnection) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar!("SELECT slate_page_url FROM app_settings")
        .fetch_one(conn)
        .await
}

/// The shoot's slate, after checking the person may see the shoot.
async fn visible_slate(
    state: &AppState,
    signed_in: &SignedIn,
    id: Uuid,
) -> Result<(Scope, Slate), AppError> {
    let scope = crud::stored_scope::<Appointments>(&state.pool, id).await?;
    signed_in
        .access
        .require(Screen::Appointments, Permission::View, scope)?;
    let mut conn = state.pool.acquire().await?;
    let slate = slate_of(&mut conn, id).await?.ok_or(AppError::NotFound)?;
    Ok((scope, slate))
}

/// One file filed under the shoot by its slate, on the slate page.
struct Filed {
    id: Uuid,
    path: String,
    how: &'static str,
    status: &'static str,
}

#[derive(Template)]
#[template(path = "shoots/slate.html")]
struct SlatePage {
    csrf_token: String,
    id: Uuid,
    slate: Slate,
    /// The web page link, when its address is set.
    link: Option<String>,
    is_admin: bool,
    /// None when the person can't see Found files on the shoot's calendar.
    filed: Option<Vec<Filed>>,
}

async fn page(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let (_, slate) = visible_slate(&state, &signed_in, id).await?;
    let mut conn = state.pool.acquire().await?;
    let link = page_url(&mut conn).await?.map(|url| slate.link(&url));
    let (all, calendars) = match signed_in
        .access
        .calendars(Screen::FoundFiles, Permission::View)
    {
        Calendars::All => (true, Vec::new()),
        Calendars::Only(ids) => (false, ids),
    };
    let filed = if all || !calendars.is_empty() {
        Some(
            sqlx::query!(
                r#"SELECT f.pkid, f.path, s.follows AS "follows!",
                          f.asset_id IS NOT NULL AS "added!", f.ignored_at IS NOT NULL AS "ignored!"
                     FROM found_file_shoots s
                     JOIN found_files f ON f.pkid = s.found_file_id
                    WHERE s.appointment_id = $1 AND ($2 OR f.calendar_id = ANY($3))
                    ORDER BY f.path
                    LIMIT 500"#,
                id,
                all,
                &calendars
            )
            .fetch_all(&mut *conn)
            .await?
            .into_iter()
            .map(|r| Filed {
                id: r.pkid,
                path: r.path,
                how: if r.follows {
                    "after the slate"
                } else {
                    "its own slate"
                },
                status: match (r.added, r.ignored) {
                    (true, _) => "added",
                    (_, true) => "ignored",
                    _ => "to check",
                },
            })
            .collect(),
        )
    } else {
        None
    };
    render(SlatePage {
        csrf_token: csrf::token(&session).await?,
        id,
        slate,
        link,
        is_admin: signed_in.access.is_admin(),
        filed,
    })
}

/// The slate's QR code, as an image for the slate page (never inline in it).
async fn svg(
    State(state): State<AppState>,
    signed_in: SignedIn,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let (_, slate) = visible_slate(&state, &signed_in, id).await?;
    let svg = field_label::qr::label_svg(&slate.label(), 400).map_err(|_| AppError::Internal)?;
    Ok((
        [
            (header::CONTENT_TYPE, "image/svg+xml"),
            (header::CACHE_CONTROL, "no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        svg,
    )
        .into_response())
}

// ===== Reading slates in found files =====

/// What a file's slate says: whether it came from a QR code, and the label.
pub type Read = Option<(bool, LabelPayload)>;

/// How far into a video to look for a QR slate, and how often.
fn scan_config() -> ScanConfig {
    ScanConfig {
        window: Duration::from_secs(120),
        interval: Duration::from_secs(2),
    }
}

/// Video the reader looks in: what field-label reads, plus the camera formats this app files
/// (MXF cards, AVCHD) and other containers ffmpeg opens.
const VIDEO: [&str; 13] = [
    "mp4", "mov", "m4v", "avi", "mts", "m2ts", "mxf", "mkv", "webm", "mpg", "mpeg", "3gp", "ogv",
];
/// Sound the reader looks in (P2 cards keep each channel as its own MXF in `AUDIO/`, which is
/// read as video: a file with no picture simply has no QR code).
const SOUND: [&str; 11] = [
    "wav", "bwf", "flac", "mp3", "m4a", "aac", "ogg", "opus", "aif", "aiff", "caf",
];
/// Photos the reader can open to look for a QR slate.
const PHOTOS: [&str; 3] = ["jpg", "jpeg", "png"];

/// What the reader can look inside.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Readable {
    Video,
    Sound,
    Photo,
    /// A camera RAW photo (CR2, CR3, NEF, ARW, DNG…), rendered by LibRaw.
    Raw,
    /// A PDF: a scan of signed paperwork, whose label is on its last page.
    Pdf,
}

pub(crate) fn readable(path: &FsPath) -> Option<Readable> {
    let name = path.file_name()?.to_string_lossy();
    if uploads::has_extension(&name, &VIDEO) {
        Some(Readable::Video)
    } else if uploads::has_extension(&name, &SOUND) {
        Some(Readable::Sound)
    } else if uploads::has_extension(&name, &PHOTOS) {
        Some(Readable::Photo)
    } else if field_label::raw::is_raw(path) {
        Some(Readable::Raw)
    } else if uploads::has_extension(&name, &["pdf"]) {
        Some(Readable::Pdf)
    } else {
        None
    }
}

/// The slate in a file: for a photo, RAW or not, a QR code; for a PDF a QR code on one of its
/// last pages (signed paperwork, never a shoot's slate); for a video a QR code in its first two minutes,
/// else its sound's timecode; for sound its timecode. Blocking, and slow for a long clip: run
/// it off the async threads.
pub fn read_file(path: &FsPath) -> Read {
    let timecode = || {
        media::audio::decode_timecode_label(path, scan_config().window).map(|label| (false, label))
    };
    match readable(path)? {
        Readable::Photo => {
            let gray = image::open(path).ok()?.to_luma8();
            field_label::qr::decode_label(&gray).map(|label| (true, label))
        }
        Readable::Video => media::video::find_qr_label(path, scan_config())
            .map(|(_, label)| (true, label))
            .or_else(timecode),
        Readable::Sound => timecode(),
        Readable::Raw => field_label::raw::decode_label(path).map(|label| (true, label)),
        // From the last page back: a release form's code is on its own last page.
        Readable::Pdf => field_label::pdf::find_label(path).map(|(_, label)| (true, label)),
    }
}

/// Whether ffmpeg and ffprobe run here.
pub fn have_ffmpeg() -> bool {
    ["ffmpeg", "ffprobe"].iter().all(|tool| {
        std::process::Command::new(tool)
            .arg("-version")
            .output()
            .is_ok_and(|o| o.status.success())
    })
}

/// Saves what was read from the find, and files it and its folder by their slates.
pub async fn save_read(
    conn: &mut PgConnection,
    found_id: Uuid,
    read: &Read,
) -> Result<(), sqlx::Error> {
    let (from_qr, label, number) = match read {
        Some((from_qr, label)) => (
            Some(*from_qr),
            serde_json::to_value(label).ok(),
            // A paperwork label's number is no shoot's slate number.
            i64::try_from(label.id)
                .ok()
                .filter(|_| crate::paperwork::paperwork_of(label).is_none()),
        ),
        None => (None, None, None),
    };
    let saved = sqlx::query_scalar!(
        r#"INSERT INTO found_file_slates (found_file_id, from_qr, label, appointment_id)
           SELECT $1, $2, $3, (SELECT pkid FROM appointments WHERE slate_number = $4)
           ON CONFLICT (found_file_id) DO UPDATE
                 SET from_qr = EXCLUDED.from_qr, label = EXCLUDED.label,
                     appointment_id = EXCLUDED.appointment_id, read_at = now(),
                     read_again = FALSE
               WHERE found_file_slates.read_again
           RETURNING (SELECT slate_group(path) FROM found_files WHERE pkid = $1) AS "run!""#,
        found_id,
        from_qr,
        label,
        number
    )
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(run) = saved {
        file_run(conn, &run).await?;
    }
    Ok(())
}

/// Files every find in the run `run` (a folder, or a camera card's numbered folders together:
/// `slate_group`) by its shoot, where the shoot is on the find's calendar: an
/// open find guesses the shoot's video, and an asset already made from one (a folder that adds
/// by itself) belongs to the shoot, unless someone said it needs no release.
pub async fn file_run(conn: &mut PgConnection, run: &str) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE found_files f SET video_id = a.video_id
           FROM found_file_shoots s
           JOIN appointments a ON a.pkid = s.appointment_id
          WHERE s.found_file_id = f.pkid AND slate_group(f.path) = $1
            AND a.calendar_id = f.calendar_id AND a.archived_at IS NULL
            AND f.asset_id IS NULL AND f.ignored_at IS NULL
            AND f.video_id IS DISTINCT FROM a.video_id",
        run
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "UPDATE assets x SET appointment_id = a.pkid
           FROM found_files f
           JOIN found_file_shoots s ON s.found_file_id = f.pkid
           JOIN appointments a ON a.pkid = s.appointment_id
          WHERE x.pkid = f.asset_id AND slate_group(f.path) = $1
            AND a.calendar_id = x.calendar_id AND a.archived_at IS NULL
            AND x.appointment_id IS NULL AND NOT x.needs_no_release",
        run
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Reads every find not read yet, still open or added by itself, one at a time, oldest first.
/// Video and sound wait when ffmpeg isn't installed. Returns how many it read.
pub async fn read_pending(pool: &PgPool, meta: &RequestMeta) -> Result<usize, AppError> {
    let mut conn = pool.acquire().await?;
    let Some(root) = files::root(&mut conn).await? else {
        return Ok(0);
    };
    drop(conn);
    let ffmpeg = tokio::task::spawn_blocking(have_ffmpeg)
        .await
        .map_err(|_| AppError::Internal)?;
    let mut done = 0;
    let mut after: Option<Uuid> = None;
    loop {
        let batch = sqlx::query!(
            "SELECT f.pkid, f.path FROM found_files f
              WHERE f.ignored_at IS NULL
                AND NOT EXISTS (SELECT 1 FROM found_file_slates s
                                 WHERE s.found_file_id = f.pkid AND NOT s.read_again)
                AND ($1::uuid IS NULL OR f.pkid > $1)
              ORDER BY f.pkid
              LIMIT 200",
            after
        )
        .fetch_all(pool)
        .await?;
        let Some(last) = batch.last() else {
            break;
        };
        after = Some(last.pkid);
        for find in batch {
            let read = match readable(FsPath::new(&find.path)) {
                None => None,
                Some(Readable::Video | Readable::Sound) if !ffmpeg => continue,
                Some(_) => {
                    let Some(file) = files::locate(&root.path, &find.path).await else {
                        continue; // gone from the NAS, or outside the root: try again later
                    };
                    read_in_background(file).await?
                }
            };
            let mut tx = audit::begin(pool, None, meta).await?;
            save_read(&mut tx, find.pkid, &read).await?;
            tx.commit().await?;
            done += 1;
        }
    }
    Ok(done)
}

async fn read_in_background(file: PathBuf) -> Result<Read, AppError> {
    tokio::task::spawn_blocking(move || read_file(&file))
        .await
        .map_err(|_| AppError::Internal)
}

/// Only one reader runs at a time; a second call while it runs does nothing, since the running
/// one reaches the new finds too.
static READING: Semaphore = Semaphore::const_new(1);

/// Reads the finds not read yet, after the request that asked has answered.
pub fn read_soon(pool: PgPool) {
    tokio::spawn(async move {
        let Ok(_running) = READING.try_acquire() else {
            return;
        };
        match read_pending(&pool, &RequestMeta::server("slate reader")).await {
            Ok(read) if read > 0 => tracing::info!(read, "slates read"),
            Ok(_) => {}
            Err(err) => tracing::warn!("reading slates failed: {err:?}"),
        }
        // After the slates: a model-only camera match goes by the find's shoot.
        match crate::cameras::read_pending(&pool, &RequestMeta::server("camera reader")).await {
            Ok(read) if read > 0 => tracing::info!(read, "cameras read"),
            Ok(_) => {}
            Err(err) => tracing::warn!("reading cameras failed: {err:?}"),
        }
    });
}

// ===== Filing inbox finds into their shoot's folder =====

/// Whether a path is in an `inbox/` folder: somewhere for files to land before they are filed.
pub fn in_inbox(path: &str) -> bool {
    let mut parts: Vec<&str> = path.split('/').collect();
    parts.pop();
    parts.contains(&"inbox")
}

/// The folder in a shoot's folder a file goes in: `stills/` for photos, else `media/`, like an
/// upload to the shoot.
pub fn shoot_subfolder(path: &str) -> &'static str {
    crate::shoots::footage::default_folder(path)
}

/// Moves an inbox find into its shoot's folder, and the find with it: its new path, and the
/// shoot's calendar and video. The caller has checked access and holds the audit transaction;
/// the file moves before the find's row changes, and the move is undone if that fails. Ok(Err)
/// is a message for the person.
pub async fn file_into_shoot(
    conn: &mut PgConnection,
    root: &str,
    found_id: Uuid,
    path: &str,
    shoot_folder: &str,
    calendar_id: Uuid,
    video_id: Uuid,
) -> Result<Result<String, String>, AppError> {
    let folder = format!("{shoot_folder}/{}", shoot_subfolder(path));
    // A video's folder is made whole the first time a file goes in it.
    crate::folders::prepare(conn, root, &folder).await?;
    let Some(moved) = uploads::move_into(root, path, &folder).await else {
        return Ok(Err(format!(
            "{path} couldn't be moved into {folder}. Check that it is still there and that the \
             server may write to the shoot's folder."
        )));
    };
    let updated = sqlx::query!(
        "UPDATE found_files SET path = $2, calendar_id = $3, video_id = $4
          WHERE pkid = $1 AND asset_id IS NULL AND ignored_at IS NULL",
        found_id,
        moved,
        calendar_id,
        video_id
    )
    .execute(&mut *conn)
    .await;
    match updated {
        Ok(done) if done.rows_affected() == 1 => Ok(Ok(moved)),
        other => {
            // Put the file back where the find says it is.
            let back = uploads::move_into(root, &moved, uploads::folder_of(path)).await;
            if back.as_deref() != Some(path) {
                tracing::warn!(
                    from = path,
                    to = moved,
                    "a filed find's file couldn't go back"
                );
            }
            other?;
            Ok(Err("That file was already added or ignored.".to_string()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slate() -> Slate {
        Slate {
            client: "Main brand".into(),
            project: "Advent hope".into(),
            location: "Studio A".into(),
            number: 42,
            name: "Sermon & choir".into(),
        }
    }

    #[test]
    fn a_slate_carries_the_shoot_and_no_extra_fields() {
        let label = slate().label();
        assert_eq!(label.id, 42);
        assert_eq!(label.client, "Main brand");
        assert_eq!(label.project, "Advent hope");
        assert_eq!(label.name, "Sermon & choir");
        assert!(label.extra.is_empty());
        assert!(label.timestamp_utc.ends_with('Z'));
        let svg = field_label::qr::label_svg(&label, 400).unwrap();
        assert!(svg.contains("<svg"));
    }

    #[test]
    fn the_link_fills_in_the_web_page() {
        assert_eq!(
            slate().link("https://example.org/slate/index.html"),
            "https://example.org/slate/index.html?client=Main%20brand&project=Advent%20hope\
             &location=Studio%20A&id=42&name=Sermon%20%26%20choir"
        );
        let nowhere = Slate {
            location: String::new(),
            ..slate()
        };
        assert!(!nowhere.link("https://x.org/s").contains("location"));
    }

    #[test]
    fn inbox_files_and_their_shoot_folders() {
        assert!(in_inbox("main/inbox/clip.mov"));
        assert!(in_inbox("main/inbox/card/C0001.MP4"));
        assert!(!in_inbox("main/E1/shoots/x/A-cam/A001/C0001.MP4"));
        assert!(!in_inbox("main/inbox"));
        assert_eq!(shoot_subfolder("main/inbox/IMG_1.JPG"), "stills");
        assert_eq!(shoot_subfolder("main/inbox/clip.mov"), "media");
        assert_eq!(shoot_subfolder("main/inbox/take.wav"), "media");
    }

    #[test]
    fn only_media_and_photos_are_read() {
        assert_eq!(readable(FsPath::new("a/C0001.MP4")), Some(Readable::Video));
        assert_eq!(
            readable(FsPath::new("XDROOT/Clip/C0001.MXF")),
            Some(Readable::Video)
        );
        assert_eq!(readable(FsPath::new("a/take.WAV")), Some(Readable::Sound));
        assert_eq!(readable(FsPath::new("a/IMG.jpg")), Some(Readable::Photo));
        assert_eq!(
            readable(FsPath::new("DCIM/100CANON/IMG_0001.CR3")),
            Some(Readable::Raw)
        );
        assert_eq!(readable(FsPath::new("a/DSC0001.ARW")), Some(Readable::Raw));
        assert_eq!(readable(FsPath::new("a/scan 7.PDF")), Some(Readable::Pdf));
        assert_eq!(readable(FsPath::new("a/C0001M01.XML")), None);
    }
}
