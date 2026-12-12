//! Footage sent to a shoot from the browser, a phone at the shoot or a desktop: every file goes
//! into the shoot's folder on the NAS, where the Found files screen offers it to be added as an
//! asset, like a copied camera card. Pictures go in `stills/`, everything else in `media/`,
//! unless the person names another folder inside the shoot (`A-cam/A002`, `sound`).
//!
//! Video whose frame rate varies (most phones) is made constant first, unless the person
//! unticks it, because Kdenlive edits at one fixed rate. That re-encode can take minutes, so it
//! runs after the page has answered, one at a time on the server; the file appears in the
//! folder when it is done, as an MP4 under the name it was sent with. If it fails, the file as
//! sent is saved instead, so no footage is ever lost. Nothing on the NAS is ever overwritten.
//!
//! Needs Modify on Appointments for the shoot's calendar. Each file that lands is written to
//! the audit log (`upload.shoot`) with who sent it and where it went.

use std::path::PathBuf;

use axum::{
    extract::{DefaultBodyLimit, Multipart, Path, State},
    response::{IntoResponse, Redirect, Response},
    routing::post,
    Router,
};
use serde_json::json;
use sqlx::PgPool;
use tokio::sync::Semaphore;
use tower_sessions::Session;
use uuid::Uuid;

use super::appointments::Appointments;
use crate::{
    access::{Permission, Screen},
    audit::{self, Event, RequestMeta},
    auth::SignedIn,
    crud::{self, ListResource},
    csrf,
    error::AppError,
    files, frame_rate,
    uploads::{self, Received},
    AppState,
};

pub fn routes() -> Router<AppState> {
    Router::new().route(
        &format!("{}/{{id}}/upload", Appointments::PATH),
        post(upload).layer(DefaultBodyLimit::disable()),
    )
}

/// Re-encodes run one at a time, so a batch of clips can't starve the server.
static CONVERTING: Semaphore = Semaphore::const_new(1);

/// Where in the shoot's folder a file goes when the person names none.
pub(crate) fn default_folder(name: &str) -> &'static str {
    if uploads::has_extension(name, &PICTURES) {
        "stills"
    } else {
        "media"
    }
}

/// Pictures a phone or camera takes (they go in `stills/`).
const PICTURES: [&str; 10] = [
    "jpg", "jpeg", "png", "heic", "heif", "dng", "webp", "tif", "tiff", "avif",
];

/// The folder inside the shoot the person typed, made safe: each part as [`uploads::safe_name`]
/// cleans a file name. "" when they typed none; Err when it climbs out (`..`).
fn inner_folder(typed: &str) -> Result<String, String> {
    let mut parts = Vec::new();
    for part in typed
        .split(['/', '\\'])
        .map(str::trim)
        .filter(|p| !p.is_empty())
    {
        if part == "." || part == ".." {
            return Err("Name a folder inside the shoot, without . or .. in it.".into());
        }
        parts.push(uploads::safe_name(part));
    }
    Ok(parts.join("/"))
}

async fn upload(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    form: Multipart,
) -> Result<Response, AppError> {
    let scope = crud::stored_scope::<Appointments>(&state.pool, id).await?;
    if !signed_in
        .access
        .allows(Screen::Appointments, Permission::Modify, scope)
    {
        return Err(AppError::Forbidden);
    }
    let refuse = |message: String| async {
        let token = csrf::token(&session).await?;
        crud::record_page::<Appointments>(&state.pool, &signed_in, &token, id, None, Some(message))
            .await
    };
    let mut conn = state.pool.acquire().await?;
    let Some(root) = files::root(&mut conn).await? else {
        return refuse("No file root is set, so there is nowhere to put the files. An admin sets it under Settings.".into()).await;
    };
    let folder_path =
        sqlx::query_scalar!("SELECT folder_path FROM appointments WHERE pkid = $1", id)
            .fetch_one(&mut *conn)
            .await?;
    drop(conn);
    let Some(shoot_folder) = folder_path else {
        return refuse(
            "This shoot has no folder on the NAS yet. Edit it and give it one first.".into(),
        )
        .await;
    };
    let received = match uploads::receive_all(form, &session, &root.path, |_| None).await? {
        Ok(received) => received,
        Err(message) => return refuse(message).await,
    };
    let fields = &received[0].fields;
    let inner = match inner_folder(fields.get("folder").map_or("", String::as_str)) {
        Ok(inner) => inner,
        Err(message) => return refuse(message).await,
    };
    let fix_rate = fields.get("constant_rate").is_some_and(|v| v == "on");

    let mut placed = 0;
    let mut converting = Vec::new();
    for file in received {
        let inner = if inner.is_empty() {
            default_folder(&file.name).to_string()
        } else {
            inner.clone()
        };
        let folder = format!("{shoot_folder}/{inner}");
        let rate = if fix_rate {
            match frame_rate::check(file.staged()).await {
                Ok(rate) => rate,
                Err(err) => {
                    tracing::info!("upload: can't read the frame rate of {}: {err}", file.name);
                    None
                }
            }
        } else {
            None
        };
        match rate {
            Some(rate) => converting.push((file, folder, rate)),
            None => match land(
                &state.pool,
                signed_in.user.pkid,
                &meta,
                id,
                &root.path,
                &folder,
                file,
                None,
            )
            .await?
            {
                Ok(()) => placed += 1,
                Err(message) => return refuse(message).await,
            },
        }
    }
    let converting_count = converting.len();
    for (file, folder, rate) in converting {
        let pool = state.pool.clone();
        let actor = signed_in.user.pkid;
        let meta = meta.clone();
        let root = root.path.clone();
        tokio::spawn(async move {
            convert_and_land(pool, actor, meta, id, root, folder, file, rate).await;
        });
    }
    let notice = match (placed, converting_count) {
        (_, 0) => "shoot_uploaded",
        (0, _) => "shoot_converting",
        _ => "shoot_some_converting",
    };
    Ok(Redirect::to(&format!("{}/{id}?notice={notice}", Appointments::PATH)).into_response())
}

/// Makes `file` constant at `rate`, then places it. When the re-encode fails the file as sent
/// is placed instead, so the footage is never lost.
#[allow(clippy::too_many_arguments)]
async fn convert_and_land(
    pool: PgPool,
    actor: Uuid,
    meta: RequestMeta,
    appointment: Uuid,
    root: String,
    folder: String,
    mut file: Received,
    rate: frame_rate::Rate,
) {
    let sent_as = file.name.clone();
    let converted = {
        let _turn = CONVERTING.acquire().await;
        let made: PathBuf = file.sibling();
        match frame_rate::make_constant(file.staged(), &made, rate).await {
            Ok(()) => {
                let name = file.renamed("mp4");
                file.replace(made, &name);
                Some(rate)
            }
            Err(err) => {
                tracing::warn!(
                    "upload: couldn't make {sent_as} constant frame rate, saving it as sent: {err}"
                );
                None
            }
        }
    };
    let landed = land(
        &pool,
        actor,
        &meta,
        appointment,
        &root,
        &folder,
        file,
        Some((sent_as.as_str(), converted)),
    )
    .await;
    match landed {
        Ok(Ok(())) => {}
        Ok(Err(message)) => tracing::warn!("upload: {sent_as} not saved: {message}"),
        Err(err) => tracing::warn!("upload: {sent_as} not saved: {err:?}"),
    }
}

/// Places `file` in `folder` and writes who sent it to the audit log. `converted` is the name
/// it was sent with and the rate it was made constant at (None when that failed), for a file
/// that went through the re-encode. Ok(Err) is a message for the person.
#[allow(clippy::too_many_arguments)]
async fn land(
    pool: &PgPool,
    actor: Uuid,
    meta: &RequestMeta,
    appointment: Uuid,
    root: &str,
    folder: &str,
    file: Received,
    converted: Option<(&str, Option<frame_rate::Rate>)>,
) -> Result<Result<(), String>, AppError> {
    let name = file.name.clone();
    // A video's folder is made whole the first time a file goes in it.
    crate::folders::prepare(&mut *pool.acquire().await?, root, folder).await?;
    let path = match file.place(root, folder, &name).await? {
        Ok(path) => path,
        Err(message) => return Ok(Err(message)),
    };
    let logged = async {
        let mut tx = audit::begin(pool, Some(actor), meta).await?;
        audit::record(
            &mut tx,
            meta,
            Event {
                action: "upload.shoot",
                actor: Some(actor),
                user: None,
                details: json!({
                    "appointment_id": appointment,
                    "path": path,
                    "sent_as": converted.map(|(sent, _)| sent),
                    "constant_rate": converted.and_then(|(_, rate)| rate).map(|r| r.ffmpeg()),
                    "rate_fix_failed": converted.is_some_and(|(_, rate)| rate.is_none()),
                }),
            },
        )
        .await?;
        tx.commit().await
    }
    .await;
    if let Err(err) = logged {
        // An upload nobody can account for is taken back.
        uploads::discard_new(root, &path).await;
        return Err(err.into());
    }
    Ok(Ok(()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_inside_the_shoot() {
        assert_eq!(inner_folder(""), Ok(String::new()));
        assert_eq!(inner_folder(" A-cam / A002/ "), Ok("A-cam/A002".into()));
        assert_eq!(inner_folder("sound\\S001"), Ok("sound/S001".into()));
        assert_eq!(inner_folder("b roll?"), Ok("b roll_".into()));
        assert!(inner_folder("../other-shoot").is_err());
        assert!(inner_folder("A-cam/./x").is_err());
    }

    #[test]
    fn pictures_go_in_stills() {
        assert_eq!(default_folder("IMG_0001.HEIC"), "stills");
        assert_eq!(default_folder("photo.jpg"), "stills");
        assert_eq!(default_folder("IMG_0002.MOV"), "media");
        assert_eq!(default_folder("voice memo.m4a"), "media");
    }
}
