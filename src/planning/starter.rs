//! "Make starter project" on a video: writes a Kdenlive project into the video's folder on the
//! NAS, built from its rundown and the assets each segment uses (the `kdenlive` crate), and
//! saves its path on the video. It also makes the video's usual folders when they aren't there
//! yet (docs/nas-layout.md). It never deletes, moves or overwrites a file: when the project is
//! already there, the new one gets the next free `_v02`, `_v03` name.
//!
//! The project sits in the video's own folder (`<series>/E012/<video>`), beside `media/` and
//! `shoots/`, and is named `<series>_<video>.kdenlive`, with no episode number, since a reorder
//! moves the folder to another slot. It names every file relative to that folder
//! (`media/footage/a.mov`, `../../../library/…`), with no fixed
//! root. Kdenlive keeps a path relative when it saves only if the file is inside the
//! project's folder, so the video's own files stay relative and the video's folder can be
//! moved or renamed with the project still opening. Files elsewhere (the calendar's library
//! and shared shoots) become full paths on Kdenlive's first save, which works because the
//! share is mounted at the same path on every computer. Kdenlive's cache and proxies go in
//! `project/cache`. Files are measured with `ffprobe` when it is installed.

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
    Asset, Clip, FfProbe, Fps, Length, MediaKind, Options, Output, Placeholder, Probe, Profile,
    Segment, Spec, TrackRef,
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

pub use crate::folders::EPISODE_FOLDERS;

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

/// How long a picture or a placeholder lasts when something follows it on its track.
const STILL_SECONDS: f64 = 5.0;

/// One asset of a segment that goes on the timeline, before it is given its place.
enum Planned<'a> {
    /// A file, on one track or (A-roll with sound) two. `frames` is its measured length; an
    /// image, or a clip that couldn't be measured, has none.
    File {
        path: PathBuf,
        media: MediaKind,
        frames: Option<u64>,
        tracks: Vec<TrackRef>,
    },
    /// A picture not shot or made yet, held by a named placeholder on its video track.
    Hold { name: &'a str, track: TrackRef },
}

impl Planned<'_> {
    fn tracks(&self) -> &[TrackRef] {
        match self {
            Planned::File { tracks, .. } => tracks,
            Planned::Hold { track, .. } => std::slice::from_ref(track),
        }
    }
}

/// The starter project's description: the segments in rundown order, end to end. Within a
/// segment its assets go in their order (`segment_assets.position`), end to end on each track:
/// each starts where the one before it on its track ends (an A-roll clip with sound starts
/// where both V1 and A1 are free). A picture asset with no file yet stands in as a named
/// placeholder on its track, and a sound one is named on the segment's guide ("still to
/// come: …"), so the editor starts from a rough assembly. A picture or placeholder lasts
/// [`STILL_SECONDS`] when something follows it on its track, else to the end of the segment.
/// A clip whose length can't be known (not measured, and the segment has no planned length)
/// and anything with no track goes in the bin, in the segment's folder. Video-wide assets go
/// in a "Video" folder.
pub fn spec(
    title: &str,
    output: Output,
    segments: &[SegmentIn],
    video_assets: &[AssetIn],
    probe: &dyn Probe,
    project_folder: &str,
) -> Spec {
    // Places are worked out in whole frames, as the project counts them, so clips laid end to
    // end meet exactly.
    let fps = Profile::named(output.default_profile()).map_or(
        Fps {
            num: 24000,
            den: 1001,
        },
        |p| p.fps,
    );
    let still = fps.frames(STILL_SECONDS);
    let mut bin = Vec::new();
    let mut out = Vec::new();
    for s in segments {
        let planned = s.planned_seconds.map(f64::from);
        let mut to_come: Vec<&str> = Vec::new();
        let mut plans = Vec::new();
        for a in &s.assets {
            let Some(path) = &a.path else {
                // Not shot or made yet: hold its place.
                match tracks_for(&a.kind, MediaKind::Video).first() {
                    Some(&track @ TrackRef::Video(_)) => plans.push(Planned::Hold {
                        name: &a.name,
                        track,
                    }),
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
            let tracks = tracks_for(&a.kind, media);
            if tracks.is_empty()
                || (media != MediaKind::Image && measured.is_none() && planned.is_none())
            {
                bin.push(bin_asset(&path, &s.title));
                continue;
            }
            plans.push(Planned::File {
                path,
                media,
                frames: measured
                    .filter(|_| media != MediaKind::Image)
                    .map(|m| fps.frames(m)),
                tracks,
            });
        }

        let planned_frames = planned.map(|p| fps.frames(p));
        let mut free: Vec<(TrackRef, u64)> = Vec::new();
        let mut clips = Vec::new();
        let mut placeholders = Vec::new();
        for (i, plan) in plans.iter().enumerate() {
            let tracks = plan.tracks();
            let free_at = |t: &TrackRef| free.iter().find(|(f, _)| f == t).map_or(0, |(_, at)| *at);
            let at = tracks.iter().map(free_at).max().unwrap_or(0);
            let followed = plans[i + 1..]
                .iter()
                .any(|p| p.tracks().iter().any(|t| tracks.contains(t)));
            // The length to give it (None: the file's own, or the rest of the segment) and how
            // far it reaches, which matters only when something follows.
            let (length, reach) = match plan {
                Planned::File {
                    frames: Some(f), ..
                } => (None, *f),
                Planned::File {
                    media: MediaKind::Image,
                    ..
                }
                | Planned::Hold { .. } => match followed {
                    true => (Some(still), still),
                    false => (None, 0),
                },
                // Not measured: the rest of the segment, or a still's length when that's used up
                // or something follows.
                Planned::File { .. } => {
                    let rest = planned_frames
                        .and_then(|p| p.checked_sub(at))
                        .filter(|r| *r > 0 && !followed)
                        .unwrap_or(still);
                    (Some(rest), rest)
                }
            };
            let start = (at > 0).then_some(Length::Frames(at));
            let length = length.map(Length::Frames);
            match plan {
                Planned::File { path, tracks, .. } => {
                    for &track in tracks {
                        clips.push(Clip {
                            asset: path.clone(),
                            track,
                            at: start,
                            from: None,
                            length,
                            folder: None,
                        });
                    }
                }
                Planned::Hold { name, track } => placeholders.push(Placeholder {
                    name: name.to_string(),
                    track: *track,
                    at: start,
                    length,
                }),
            }
            for &t in tracks {
                match free.iter_mut().find(|(f, _)| *f == t) {
                    Some(slot) => slot.1 = at + reach,
                    None => free.push((t, at + reach)),
                }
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
        saved_in: None,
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
pub(crate) fn create_new(folder: &FsPath, base: &str) -> std::io::Result<(String, std::fs::File)> {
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

/// The project's file name: the series' folder name and the video's own folder name,
/// `sunday-service_advent-hope`. No episode number: a reorder moves the video's folder to
/// another slot (`E012/advent-hope` to `E013/advent-hope`), and the project's name stays
/// right. Without a series folder, the folder above the video's slot stands in.
pub fn project_base(series_folder: Option<&str>, video_folder: &str) -> String {
    let last = |p: &str| p.rsplit('/').next().unwrap_or("video").to_string();
    let video = last(video_folder);
    let series = match series_folder {
        Some(s) => last(s),
        None => video_folder
            .rsplit('/')
            .nth(2)
            .unwrap_or("video")
            .to_string(),
    };
    format!("{series}_{video}")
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
                  s.folder_path AS series_folder, f.code AS format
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
            ORDER BY sa.position"#,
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
    let base = project_base(video.series_folder.as_deref(), &folder);
    // Measuring files and writing to the share block, so off the async threads.
    let written = tokio::task::spawn_blocking(move || -> Result<String, String> {
        let mut spec = spec(
            &title,
            output,
            &segments,
            &video_assets,
            &FfProbe,
            &project_folder,
        );
        // Paths relative to the video's folder, where the project is saved.
        spec.saved_in = Some(episode_dir.clone());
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
        let (name, mut file) = create_new(&episode_dir, &base)
            .map_err(|e| format!("Couldn't write in {}: {e}", episode_dir.display()))?;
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
    let path = format!("{folder}/{name}");
    sqlx::query!(
        "UPDATE videos SET project_path = $2 WHERE pkid = $1",
        id,
        path
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    // The video's folders exist now: say in them what they hold. A failure only waits for
    // the hourly pass.
    if let Err(err) = crate::folder_files::refresh(&state.pool, Some(id)).await {
        tracing::warn!("folder files after starter project: {err:?}");
    }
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
            project_base(
                Some("main-brand/sunday-service"),
                "main-brand/sunday-service/E012/advent-hope"
            ),
            "sunday-service_advent-hope"
        );
        assert_eq!(
            project_base(None, "main-brand/sunday-service/2026-12-24/christmas-eve"),
            "sunday-service_christmas-eve"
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
                    asset("b_roll", "/nas/b2.mov"), // after b.mov on V2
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
        let placed: Vec<(String, String, Option<Length>, Option<Length>)> = intro
            .clips
            .iter()
            .map(|c| {
                (
                    c.asset.display().to_string(),
                    c.track.to_string(),
                    c.at,
                    c.length,
                )
            })
            .collect();
        // Not measured: each runs to the end of the 30 seconds (719 frames at 23.98), except
        // b.mov, which b2.mov follows: it gets 5 seconds (120 frames).
        let rest = Some(Length::Frames(719));
        assert_eq!(
            placed,
            vec![
                ("/nas/a.mp4".into(), "V1".into(), None, rest),
                ("/nas/a.mp4".into(), "A1".into(), None, rest),
                (
                    "/nas/b.mov".into(),
                    "V2".into(),
                    None,
                    Some(Length::Frames(120))
                ),
                (
                    "/nas/b2.mov".into(),
                    "V2".into(),
                    Some(Length::Frames(120)),
                    Some(Length::Frames(599))
                ),
                ("/nas/theme.wav".into(), "A3".into(), None, rest),
            ]
        );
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
                    planned("a_roll", "Second angle"), // first on V1, then the file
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
        assert_eq!(holds(1), vec![("Second angle".into(), "V1".into())]);
        assert_eq!(
            spec.segments[1].placeholders[0].length,
            Some(Length::Frames(120))
        );
        assert_eq!(spec.segments[1].clips[0].at, Some(Length::Frames(120)));
        assert_eq!(spec.segments[1].note, None);
        // Only placeholders and no planned length: a minute, like an empty segment.
        assert_eq!(spec.segments[2].planned, Some(Length::Seconds(60.0)));
        assert!(spec.assets.is_empty());
        // And it lays out.
        kdenlive::generate(&spec, &GuessProbe, &Options::default()).unwrap();
    }

    /// Measured lengths, by file name.
    struct Measured;

    impl Probe for Measured {
        fn probe(&self, path: &FsPath) -> Result<kdenlive::MediaInfo, String> {
            let seconds = match path.file_name().and_then(|n| n.to_str()) {
                Some("one.mov") => Some(2.5),
                Some("two.mov") => Some(3.3),
                Some("three.mov") => Some(4.1),
                Some("host.mp4") => Some(10.0),
                _ => None,
            };
            Ok(kdenlive::MediaInfo {
                kind: kdenlive::probe::kind_from_name(path),
                seconds,
            })
        }
    }

    #[test]
    fn a_segments_assets_follow_each_other_in_their_order() {
        let segments = vec![SegmentIn {
            title: "Tour".into(),
            kind: "Main".into(),
            planned_seconds: Some(20),
            assets: vec![
                asset("b_roll", "/nas/one.mov"),
                planned("graphic", "Map"),
                asset("a_roll", "/nas/host.mp4"),
                asset("photo", "/nas/old.jpg"),
                asset("b_roll", "/nas/two.mov"),
                asset("b_roll", "/nas/three.mov"),
            ],
        }];
        let spec = spec(
            "Show 3",
            Output::LongForm,
            &segments,
            &[],
            &Measured,
            "/nas/project/cache",
        );
        let tour = &spec.segments[0];
        let frames = |l: Option<Length>| match l {
            None => 0,
            Some(Length::Frames(f)) => f,
            Some(other) => panic!("{other:?}"),
        };
        // V2, in order: one.mov (60 frames), the Map placeholder (120), old.jpg (120),
        // two.mov (79), three.mov to its end. Each starts where the one before ends.
        let v2: Vec<(String, u64)> = tour
            .clips
            .iter()
            .filter(|c| c.track == TrackRef::Video(2))
            .map(|c| (c.asset.display().to_string(), frames(c.at)))
            .collect();
        assert_eq!(
            v2,
            vec![
                ("/nas/one.mov".into(), 0),
                ("/nas/old.jpg".into(), 180),
                ("/nas/two.mov".into(), 300),
                ("/nas/three.mov".into(), 379),
            ]
        );
        assert_eq!(tour.placeholders[0].name, "Map");
        assert_eq!(frames(tour.placeholders[0].at), 60);
        assert_eq!(frames(tour.placeholders[0].length), 120);
        // The host is on its own tracks, from the start.
        assert!(tour
            .clips
            .iter()
            .filter(|c| c.asset.ends_with("host.mp4"))
            .all(|c| c.at.is_none() && c.length.is_none()));
        // It lays out with nothing overlapping.
        kdenlive::generate(&spec, &Measured, &Options::default()).unwrap();
    }
}
