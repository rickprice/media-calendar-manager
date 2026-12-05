//! "Make starter project" on a video: writes a Kdenlive project into the video's folder on the
//! NAS, built from its rundown and the assets each segment uses (the `kdenlive` crate), and
//! saves its path on the video. It also makes the episode's usual folders
//! (docs/nas-layout.md). It never deletes, moves or overwrites a file: when the project is
//! already there, the new one gets the next free `_v02`, `_v03` name.
//!
//! Clip paths are full paths under the server's file root. The share is mounted at that same
//! path on every editing computer, so the project opens anywhere as it is. Files are measured
//! with `ffprobe` when it is installed.

use std::{
    io::Write,
    path::{Path as FsPath, PathBuf},
};

use axum::{
    extract::{Path, State},
    response::{IntoResponse, Redirect, Response},
    Form,
};
use kdenlive::{
    Asset, Clip, FfProbe, Length, MediaKind, Options, Output, Placeholder, Probe, Segment, Spec,
    TrackRef,
};
use serde::Deserialize;
use tower_sessions::Session;
use uuid::Uuid;

use super::videos::Videos;
use crate::{
    access::{Permission, Screen},
    audit::RequestMeta,
    auth::SignedIn,
    crud::{
        self,
        write::{self, Need},
        ListResource,
    },
    error::AppError,
    files, AppState,
};

/// The folders every episode gets, inside its own folder.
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

/// A placeholder's length for a segment with no planned length and nothing placed in it.
const DEFAULT_SECONDS: f64 = 60.0;

/// One asset, as the starter project uses it.
#[derive(Debug, Clone)]
pub struct AssetIn {
    pub name: String,
    /// The asset kind's code: `a_roll`, `music` …
    pub kind: String,
    /// The full path on the person's computer; `None` while the file doesn't exist yet.
    pub path: Option<String>,
}

/// One segment of the rundown.
#[derive(Debug, Clone)]
pub struct SegmentIn {
    pub title: String,
    /// The segment kind's label, for the guide colour.
    pub kind: String,
    pub planned_seconds: Option<i32>,
    pub assets: Vec<AssetIn>,
}

/// Where an asset of `kind` goes on the timeline, if anywhere: A-roll on V1 (and its sound on
/// A1), B-roll, stock and pictures on V2, voice-over on A2, music on A3, effects on A4.
/// Thumbnails, captions and the rest only go in the bin.
fn tracks_for(kind: &str, media: MediaKind) -> Vec<TrackRef> {
    match kind {
        "a_roll" if media == MediaKind::AudioVideo => {
            vec![TrackRef::Video(1), TrackRef::Audio(1)]
        }
        "a_roll" => vec![TrackRef::Video(1)],
        "b_roll" | "stock" | "graphic" | "lower_third" | "photo" => vec![TrackRef::Video(2)],
        "voiceover" => vec![TrackRef::Audio(2)],
        "music" => vec![TrackRef::Audio(3)],
        "sfx" => vec![TrackRef::Audio(4)],
        _ => Vec::new(),
    }
}

/// The starter project's description: the segments in rundown order, end to end. Each segment
/// gets the first asset of each track its assets go on; a clip whose length can't be known
/// (not measured, and the segment has no planned length) and everything else goes in the bin,
/// in the segment's folder. A picture asset with no file yet stands in as a named placeholder
/// on its track, and a sound one is named on the segment's guide ("still to come: …"), so the
/// editor starts from a rough assembly. Video-wide assets go in a "Video" folder.
pub fn spec(
    title: &str,
    output: Output,
    segments: &[SegmentIn],
    video_assets: &[AssetIn],
    probe: &dyn Probe,
    project_folder: &str,
) -> Spec {
    let mut bin = Vec::new();
    let mut out = Vec::new();
    for s in segments {
        let mut clips = Vec::new();
        let mut placeholders = Vec::new();
        let mut to_come: Vec<&str> = Vec::new();
        let mut used: Vec<TrackRef> = Vec::new();
        let planned = s.planned_seconds.map(f64::from);
        // Files first, so a file always gets its track before a placeholder could.
        let (files, missing): (Vec<&AssetIn>, Vec<&AssetIn>) =
            s.assets.iter().partition(|a| a.path.is_some());
        for a in files.into_iter().chain(missing) {
            let Some(path) = &a.path else {
                // Not shot or made yet: hold its place.
                let tracks = tracks_for(&a.kind, MediaKind::Video);
                match tracks.first() {
                    Some(&track @ TrackRef::Video(_)) if !used.contains(&track) => {
                        used.push(track);
                        placeholders.push(Placeholder {
                            name: a.name.clone(),
                            track,
                            at: None,
                            length: None,
                        });
                    }
                    Some(_) => to_come.push(&a.name),
                    None => {}
                }
                continue;
            };
            let path = PathBuf::from(path);
            let info = probe.probe(&path).ok();
            let media = info
                .map(|i| i.kind)
                .unwrap_or_else(|| kdenlive::probe::kind_from_name(&path));
            let measured = info.and_then(|i| i.seconds);
            let length = match (media, measured, planned) {
                (MediaKind::Image, _, _) => None,
                (_, Some(_), _) => None,
                (_, None, Some(p)) => Some(Length::Seconds(p)),
                (_, None, None) => {
                    bin.push(bin_asset(&path, &s.title));
                    continue;
                }
            };
            let tracks = tracks_for(&a.kind, media);
            if tracks.is_empty() || tracks.iter().any(|t| used.contains(t)) {
                bin.push(bin_asset(&path, &s.title));
                continue;
            }
            for track in tracks {
                used.push(track);
                clips.push(Clip {
                    asset: path.clone(),
                    track,
                    at: None,
                    from: None,
                    length,
                    folder: None,
                });
            }
        }
        let planned = match (planned, clips.is_empty()) {
            (Some(p), _) => Some(Length::Seconds(p)),
            (None, true) => Some(Length::Seconds(DEFAULT_SECONDS)),
            (None, false) => None,
        };
        out.push(Segment {
            title: s.title.clone(),
            kind: Some(s.kind.clone()),
            planned,
            clips,
            placeholders,
            note: (!to_come.is_empty()).then(|| format!("still to come: {}", to_come.join(", "))),
        });
    }
    for a in video_assets {
        if let Some(path) = &a.path {
            bin.push(bin_asset(FsPath::new(path), "Video"));
        }
    }
    Spec {
        title: title.to_string(),
        output,
        profile: None,
        media_root: None,
        project_folder: Some(PathBuf::from(project_folder)),
        tracks: Default::default(),
        segments: out,
        assets: bin,
    }
}

fn bin_asset(path: &FsPath, folder: &str) -> Asset {
    Asset {
        path: path.to_path_buf(),
        folder: Some(folder.to_string()),
        length: None,
    }
}

/// `base.kdenlive`, or `base_v02.kdenlive`, `base_v03.kdenlive` … : the first name not taken in
/// `folder`, created empty so nothing else can take it. Never opens an existing file.
fn create_new(folder: &FsPath, base: &str) -> std::io::Result<(String, std::fs::File)> {
    for n in 1..1000 {
        let name = if n == 1 {
            format!("{base}.kdenlive")
        } else {
            format!("{base}_v{n:02}.kdenlive")
        };
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(folder.join(&name))
        {
            Ok(file) => return Ok((name, file)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other("no free project name"))
}

/// The project's file name: the series' folder name and the episode's code,
/// `sunday-service_E012` (or `sunday-service_2026-12-24`).
pub fn project_base(video_folder: &str) -> String {
    let mut parts = video_folder.rsplit('/');
    let episode = parts.next().unwrap_or("video");
    let series = parts.next().unwrap_or("video");
    let code = episode.split('_').next().unwrap_or(episode);
    format!("{series}_{code}")
}

#[derive(Debug, Deserialize)]
pub struct StarterForm {
    pub csrf_token: String,
}

/// Writes the starter project. Needs Videos modify on the video.
pub async fn make(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    Form(form): Form<StarterForm>,
) -> Result<Response, AppError> {
    let scope = crud::stored_scope::<Videos>(&state.pool, id).await?;
    let mut tx = write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        &form.csrf_token,
        Need::Screen(Screen::Videos, Permission::Modify, scope),
    )
    .await?;
    // Every refusal is logged and shown at the top of the video's page, so a project that
    // wasn't made never goes unnoticed.
    let refuse = |message: &str| {
        tracing::warn!(video = %id, "starter project not made: {message}");
        crud::record_page::<Videos>(
            &state.pool,
            &signed_in,
            &form.csrf_token,
            id,
            None,
            Some(message.to_string()),
        )
    };

    let Some(root) = files::root(&mut tx).await? else {
        drop(tx);
        return refuse("There is no file root yet: an admin sets it under Admin > Settings.").await;
    };
    let video = sqlx::query!(
        r#"SELECT v.folder_path, v.working_title, v.episode_number, s.title AS series,
                  f.code AS format
             FROM videos v JOIN series s ON s.pkid = v.series_id
             JOIN video_formats f ON f.pkid = v.format_id
            WHERE v.pkid = $1 AND v.archived_at IS NULL FOR UPDATE OF v"#,
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;
    let Some(folder) = video.folder_path else {
        drop(tx);
        return refuse(
            "This video has no folder on the NAS yet: give it one in its details below.",
        )
        .await;
    };
    let full = |path: &str| {
        PathBuf::from(&root.path)
            .join(path)
            .to_string_lossy()
            .into_owned()
    };

    let rows = sqlx::query!(
        r#"SELECT g.pkid, g.title, k.label AS kind, g.planned_seconds
             FROM segments g JOIN segment_kinds k ON k.pkid = g.kind_id
            WHERE g.video_id = $1 AND g.archived_at IS NULL
            ORDER BY g.position"#,
        id
    )
    .fetch_all(&mut *tx)
    .await?;
    if rows.is_empty() {
        drop(tx);
        return refuse("Add the rundown first: the starter project lays out the video's segments.")
            .await;
    }
    let asset_in = |name: String, kind: String, path: Option<String>| AssetIn {
        name,
        kind,
        path: path.map(|p| full(&p)),
    };
    let used = sqlx::query!(
        r#"SELECT sa.segment_id, a.name, k.code AS kind, a.file_path
             FROM segment_assets sa
             JOIN segments g ON g.pkid = sa.segment_id AND g.archived_at IS NULL
             JOIN assets a ON a.pkid = sa.asset_id AND a.archived_at IS NULL
             JOIN asset_kinds k ON k.pkid = a.kind_id
            WHERE g.video_id = $1 AND sa.archived_at IS NULL
            ORDER BY k.sort_order, lower(a.name)"#,
        id
    )
    .fetch_all(&mut *tx)
    .await?;
    let mut segments: Vec<SegmentIn> = rows
        .iter()
        .map(|r| SegmentIn {
            title: r.title.clone(),
            kind: r.kind.clone(),
            planned_seconds: r.planned_seconds,
            assets: Vec::new(),
        })
        .collect();
    for u in used {
        if let Some(i) = rows.iter().position(|r| r.pkid == u.segment_id) {
            segments[i]
                .assets
                .push(asset_in(u.name, u.kind, u.file_path));
        }
    }
    let video_assets: Vec<AssetIn> = sqlx::query!(
        r#"SELECT a.name, k.code AS kind, a.file_path AS "file_path!"
             FROM video_assets va
             JOIN assets a ON a.pkid = va.asset_id AND a.archived_at IS NULL
             JOIN asset_kinds k ON k.pkid = a.kind_id
            WHERE va.video_id = $1 AND va.archived_at IS NULL AND a.file_path IS NOT NULL
            ORDER BY k.sort_order, lower(a.name)"#,
        id
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|r| asset_in(r.name, r.kind, Some(r.file_path)))
    .collect();

    let title = match video.episode_number {
        Some(n) => format!("{} {n}: {}", video.series, video.working_title),
        None => format!("{}: {}", video.series, video.working_title),
    };
    let episode_dir = PathBuf::from(&root.path).join(&folder);
    let project_folder = full(&format!("{folder}/project/cache"));
    // A Short gets the vertical template; everything else the long-form one.
    let output = Output::for_format(&video.format);
    let base = project_base(&folder);
    // Measuring files and writing to the share block, so off the async threads.
    let written = tokio::task::spawn_blocking(move || -> Result<String, String> {
        let spec = spec(
            &title,
            output,
            &segments,
            &video_assets,
            &FfProbe,
            &project_folder,
        );
        let project = kdenlive::generate(&spec, &FfProbe, &Options::default())
            .map_err(|e| format!("The project couldn't be laid out: {e}"))?;
        for sub in EPISODE_FOLDERS {
            std::fs::create_dir_all(episode_dir.join(sub)).map_err(|e| {
                format!(
                    "Couldn't make the folder {}: {e}",
                    episode_dir.join(sub).display()
                )
            })?;
        }
        let project_dir = episode_dir.join("project");
        let (name, mut file) = create_new(&project_dir, &base)
            .map_err(|e| format!("Couldn't write in {}: {e}", project_dir.display()))?;
        file.write_all(project.xml.as_bytes())
            .and_then(|()| file.sync_all())
            .map_err(|e| format!("Couldn't write {name}: {e}"))?;
        Ok(name)
    })
    .await
    .map_err(|_| AppError::Internal)?;
    let name = match written {
        Ok(name) => name,
        Err(message) => {
            drop(tx);
            return refuse(&message).await;
        }
    };
    let path = format!("{folder}/project/{name}");
    sqlx::query!(
        "UPDATE videos SET project_path = $2 WHERE pkid = $1",
        id,
        path
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Redirect::to(&format!("{}/{id}?notice=starter_made", Videos::PATH)).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use kdenlive::GuessProbe;

    fn asset(kind: &str, path: &str) -> AssetIn {
        AssetIn {
            name: path.into(),
            kind: kind.into(),
            path: Some(path.into()),
        }
    }

    /// An asset whose file doesn't exist yet.
    fn planned(kind: &str, name: &str) -> AssetIn {
        AssetIn {
            name: name.into(),
            kind: kind.into(),
            path: None,
        }
    }

    #[test]
    fn project_names_come_from_the_folders() {
        assert_eq!(
            project_base("main-brand/sunday-service/E012_advent-hope"),
            "sunday-service_E012"
        );
        assert_eq!(
            project_base("main-brand/sunday-service/2026-12-24_christmas-eve"),
            "sunday-service_2026-12-24"
        );
    }

    #[test]
    fn assets_go_on_tracks_by_kind_and_the_rest_in_the_bin() {
        let segments = vec![
            SegmentIn {
                title: "Intro".into(),
                kind: "Intro".into(),
                planned_seconds: Some(30),
                assets: vec![
                    asset("a_roll", "/nas/a.mp4"),
                    asset("b_roll", "/nas/b.mov"),
                    asset("b_roll", "/nas/b2.mov"), // V2 taken: bin
                    asset("music", "/nas/theme.wav"),
                    asset("thumbnail", "/nas/thumb.png"), // never placed
                ],
            },
            SegmentIn {
                title: "Talk".into(),
                kind: "Main".into(),
                planned_seconds: None,
                assets: vec![asset("music", "/nas/bed.wav")], // no length known: bin
            },
        ];
        let spec = spec(
            "Show 1: Hope",
            Output::LongForm,
            &segments,
            &[asset("captions", "/nas/en.srt")],
            &GuessProbe,
            "/nas/project/cache",
        );
        let intro = &spec.segments[0];
        let placed: Vec<(String, String)> = intro
            .clips
            .iter()
            .map(|c| (c.asset.display().to_string(), c.track.to_string()))
            .collect();
        assert_eq!(
            placed,
            vec![
                ("/nas/a.mp4".into(), "V1".into()),
                ("/nas/a.mp4".into(), "A1".into()),
                ("/nas/b.mov".into(), "V2".into()),
                ("/nas/theme.wav".into(), "A3".into()),
            ]
        );
        assert!(intro
            .clips
            .iter()
            .all(|c| c.length == Some(Length::Seconds(30.0))));
        // Nothing placed and no planned length: a one-minute placeholder.
        assert!(spec.segments[1].clips.is_empty());
        assert_eq!(spec.segments[1].planned, Some(Length::Seconds(60.0)));
        let bin: Vec<(String, String)> = spec
            .assets
            .iter()
            .map(|a| (a.path.display().to_string(), a.folder.clone().unwrap()))
            .collect();
        assert_eq!(
            bin,
            vec![
                ("/nas/b2.mov".into(), "Intro".into()),
                ("/nas/thumb.png".into(), "Intro".into()),
                ("/nas/bed.wav".into(), "Talk".into()),
                ("/nas/en.srt".into(), "Video".into()),
            ]
        );
        // And it lays out.
        kdenlive::generate(&spec, &GuessProbe, &Options::default()).unwrap();
    }

    #[test]
    fn assets_without_files_hold_their_place() {
        let segments = vec![
            SegmentIn {
                title: "Welcome".into(),
                kind: "Intro".into(),
                planned_seconds: Some(20),
                assets: vec![
                    planned("a_roll", "Host to camera"), // V1
                    planned("b_roll", "Church outside"), // V2
                    planned("music", "Theme"),           // sound: on the guide
                    planned("thumbnail", "Thumb"),       // never on the timeline
                ],
            },
            SegmentIn {
                title: "Talk".into(),
                kind: "Main".into(),
                planned_seconds: Some(90),
                assets: vec![
                    planned("a_roll", "Second angle"), // V1 goes to the file below
                    asset("a_roll", "/nas/talk.mp4"),
                ],
            },
            SegmentIn {
                title: "Prayer".into(),
                kind: "Main".into(),
                planned_seconds: None,
                assets: vec![planned("b_roll", "Candles")],
            },
        ];
        let spec = spec(
            "Show 2",
            Output::LongForm,
            &segments,
            &[planned("captions", "English")],
            &GuessProbe,
            "/nas/project/cache",
        );
        let holds = |i: usize| -> Vec<(String, String)> {
            spec.segments[i]
                .placeholders
                .iter()
                .map(|p| (p.name.clone(), p.track.to_string()))
                .collect()
        };
        assert_eq!(
            holds(0),
            vec![
                ("Host to camera".into(), "V1".into()),
                ("Church outside".into(), "V2".into())
            ]
        );
        assert_eq!(
            spec.segments[0].note.as_deref(),
            Some("still to come: Theme")
        );
        assert!(holds(1).is_empty());
        assert_eq!(
            spec.segments[1].note.as_deref(),
            Some("still to come: Second angle")
        );
        // Only placeholders and no planned length: a minute, like an empty segment.
        assert_eq!(spec.segments[2].planned, Some(Length::Seconds(60.0)));
        assert!(spec.assets.is_empty());
        // And it lays out.
        kdenlive::generate(&spec, &GuessProbe, &Options::default()).unwrap();
    }
}
