//! Turns a [`Spec`] into a laid-out project: bin clips and folders, what sits where on
//! which track, and the guides. Everything here is in frames.

use crate::probe::{kind_from_name, MediaKind, Probe};
use crate::spec::{Output, Spec, TrackRef};
use crate::time::{Length, Profile};
use crate::Error;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

/// Guide colours, the same nine Kdenlive starts a project with.
pub(crate) const PALETTE: [&str; 9] = [
    "#9b59b6", "#3daee9", "#1abc9c", "#1cdc9a", "#c9ce3b", "#fdbc4b", "#f39c1f", "#f47750",
    "#da4453",
];

/// Hands out uuids, random or numbered.
pub(crate) struct Ids {
    fixed: bool,
    next: u128,
}

impl Ids {
    pub(crate) fn new(fixed: bool) -> Ids {
        Ids { fixed, next: 1 }
    }

    pub(crate) fn uuid(&mut self) -> Uuid {
        if self.fixed {
            self.next += 1;
            Uuid::from_u128(self.next - 1)
        } else {
            Uuid::new_v4()
        }
    }

    /// Kdenlive's document id is the creation time in milliseconds.
    pub(crate) fn document_id(&self) -> u128 {
        if self.fixed {
            0
        } else {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_millis())
        }
    }
}

pub(crate) enum Source {
    File { resource: String, kind: MediaKind },
    Color { rgba: String },
}

pub(crate) struct BinClip {
    pub id: u32,
    pub control: Uuid,
    pub name: Option<String>,
    pub folder: Option<u32>,
    pub source: Source,
    /// Frames, when known.
    pub length: Option<u64>,
    /// Why the length isn't known.
    probe_error: Option<String>,
}

impl BinClip {
    pub(crate) fn has_audio(&self) -> bool {
        matches!(
            self.source,
            Source::File {
                kind: MediaKind::AudioVideo | MediaKind::Audio,
                ..
            }
        )
    }

    pub(crate) fn has_video(&self) -> bool {
        !matches!(
            self.source,
            Source::File {
                kind: MediaKind::Audio,
                ..
            }
        )
    }
}

/// One clip on a track.
pub(crate) struct Placement {
    pub start: u64,
    pub clip: usize,
    pub source_in: u64,
    pub length: u64,
    segment: usize,
}

pub(crate) struct Guide {
    pub position: u64,
    pub length: u64,
    pub comment: String,
    pub category: usize,
}

pub(crate) struct Project {
    pub profile: Profile,
    pub output: Output,
    pub title: String,
    /// The `root` the paths are taken from; empty when they are relative to the project
    /// file's own folder ([`Spec::saved_in`]).
    pub root: String,
    /// Kdenlive's project folder (Project Settings > Project folder), for its cache and
    /// proxies.
    pub project_folder: Option<String>,
    pub folders: Vec<(u32, String)>,
    pub sequence_folder: u32,
    pub sequence_id: u32,
    pub sequence_uuid: Uuid,
    pub clips: Vec<BinClip>,
    /// Index 0 is V1.
    pub video: Vec<Vec<Placement>>,
    /// Index 0 is A1.
    pub audio: Vec<Vec<Placement>>,
    pub guides: Vec<Guide>,
    /// Guide category names, in order; colours come from [`PALETTE`].
    pub categories: Vec<String>,
    /// Frames.
    pub total: u64,
    /// Files that couldn't be probed.
    pub warnings: Vec<String>,
}

struct Builder<'a> {
    spec: &'a Spec,
    probe: &'a dyn Probe,
    profile: Profile,
    next_id: u32,
    folders: Vec<(u32, String)>,
    clips: Vec<BinClip>,
    by_path: HashMap<PathBuf, usize>,
    declared: HashMap<PathBuf, Length>,
    warnings: Vec<String>,
}

impl Builder<'_> {
    fn id(&mut self) -> u32 {
        self.next_id += 1;
        self.next_id - 1
    }

    fn folder(&mut self, name: &str) -> u32 {
        if let Some((id, _)) = self.folders.iter().find(|(_, n)| n == name) {
            return *id;
        }
        let id = self.id();
        self.folders.push((id, name.to_string()));
        id
    }

    fn resolve(&self, asset: &Path) -> PathBuf {
        match &self.spec.media_root {
            Some(root) => root.join(asset),
            None => asset.to_path_buf(),
        }
    }

    /// The bin clip for a file, added on first use.
    fn file_clip(&mut self, asset: &Path, folder: &str, ids: &mut Ids) -> usize {
        let path = self.resolve(asset);
        if let Some(&i) = self.by_path.get(&path) {
            return i;
        }
        let probed = self.probe.probe(&path);
        let declared = self
            .declared
            .get(asset)
            .or_else(|| self.declared.get(&path))
            .copied();
        let fps = self.profile.fps;
        let (kind, seconds, probe_error) = match probed {
            Ok(info) => (info.kind, info.seconds, None),
            Err(e) => {
                self.warnings.push(format!("{}: {e}", path.display()));
                (kind_from_name(&path), None, Some(e))
            }
        };
        // A probed length beats a typed one.
        let length = seconds
            .map(|s| fps.frames(s))
            .or_else(|| declared.map(|l| l.frames(fps)));
        let probe_error = if length.is_none() && kind != MediaKind::Image {
            Some(probe_error.unwrap_or_else(|| "it couldn't be probed".to_string()))
        } else {
            None
        };
        let folder = self.folder(folder);
        let id = self.id();
        let resource = match &self.spec.saved_in {
            Some(saved_in) => written_path(&path, saved_in),
            None => path.to_string_lossy().into_owned(),
        };
        self.clips.push(BinClip {
            id,
            control: ids.uuid(),
            name: None,
            folder: Some(folder),
            source: Source::File { resource, kind },
            length,
            probe_error,
        });
        self.by_path.insert(path, self.clips.len() - 1);
        self.clips.len() - 1
    }
}

pub(crate) fn build(spec: &Spec, probe: &dyn Probe, ids: &mut Ids) -> Result<Project, Error> {
    let name = spec.profile_name();
    let profile = Profile::named(name).ok_or_else(|| Error::UnknownProfile(name.to_string()))?;
    let (nv, na) = (spec.tracks.video, spec.tracks.audio);
    if !(1..=20).contains(&nv) || na > 20 {
        return Err(Error::TrackCount);
    }
    let fps = profile.fps;
    let mut b = Builder {
        spec,
        probe,
        profile: profile.clone(),
        next_id: 1,
        folders: Vec::new(),
        clips: Vec::new(),
        by_path: HashMap::new(),
        declared: spec
            .assets
            .iter()
            .filter_map(|a| Some((a.path.clone(), a.length?)))
            .collect(),
        warnings: Vec::new(),
    };
    let sequence_folder = b.folder("Sequences");
    let sequence_id = b.id();
    let sequence_uuid = ids.uuid();

    for asset in &spec.assets {
        let folder = asset.folder.as_deref().unwrap_or("Media");
        b.file_clip(&asset.path, folder, ids);
    }

    let mut categories: Vec<String> = Vec::new();
    let mut video: Vec<Vec<Placement>> = (0..nv).map(|_| Vec::new()).collect();
    let mut audio: Vec<Vec<Placement>> = (0..na).map(|_| Vec::new()).collect();
    let mut guides = Vec::new();
    let mut cursor = 0u64;

    for (si, seg) in spec.segments.iter().enumerate() {
        let planned = seg.planned.map_or(0, |l| l.frames(fps));
        let mut end = planned;
        let mut has_picture_on_v1 = false;
        for clip in &seg.clips {
            let track = clip.track;
            let (exists, is_audio) = match track {
                TrackRef::Video(n) => (n <= nv, false),
                TrackRef::Audio(n) => (n <= na, true),
            };
            if !exists {
                return Err(Error::NoSuchTrack {
                    segment: seg.title.clone(),
                    track,
                    video: nv,
                    audio: na,
                });
            }
            let ci = b.file_clip(
                &clip.asset,
                clip.folder.as_deref().unwrap_or(&seg.title),
                ids,
            );
            let bin = &b.clips[ci];
            let wrong = |reason| Error::WrongTrack {
                segment: seg.title.clone(),
                path: clip.asset.clone(),
                track,
                reason,
            };
            if is_audio && !bin.has_audio() {
                return Err(wrong("it has no sound"));
            }
            if !is_audio && !bin.has_video() {
                return Err(wrong("it has no picture; put it on an audio track"));
            }
            let at = clip.at.map_or(0, |l| l.frames(fps));
            let source_in = clip.from.map_or(0, |l| l.frames(fps));
            let is_image = matches!(
                bin.source,
                Source::File {
                    kind: MediaKind::Image,
                    ..
                }
            );
            let length = match (clip.length, bin.length) {
                (Some(l), _) => l.frames(fps),
                (None, _) if is_image => planned
                    .checked_sub(at)
                    .filter(|l| *l > 0)
                    .unwrap_or_else(|| fps.frames(5.0)),
                (None, Some(total)) => total.saturating_sub(source_in),
                (None, None) => {
                    return Err(Error::UnknownLength {
                        segment: seg.title.clone(),
                        path: clip.asset.clone(),
                        reason: bin.probe_error.clone().unwrap_or_default(),
                    })
                }
            };
            if !is_image {
                if let Some(total) = bin.length {
                    if source_in + length > total || length == 0 {
                        return Err(Error::PastEnd {
                            segment: seg.title.clone(),
                            path: clip.asset.clone(),
                            frames: total,
                        });
                    }
                }
            }
            let place = Placement {
                start: cursor + at,
                clip: ci,
                source_in,
                length,
                segment: si,
            };
            end = end.max(at + length);
            match track {
                TrackRef::Video(n) => {
                    has_picture_on_v1 |= n == 1;
                    video[usize::from(n) - 1].push(place);
                }
                TrackRef::Audio(n) => audio[usize::from(n) - 1].push(place),
            }
        }
        // Placeholders for pictures still to come; by default each runs to the end of the
        // segment as far as the clips have set it.
        let mut stand_ins = Vec::new();
        for ph in &seg.placeholders {
            let n = match ph.track {
                TrackRef::Video(n) if n <= nv => n,
                TrackRef::Video(_) => {
                    return Err(Error::NoSuchTrack {
                        segment: seg.title.clone(),
                        track: ph.track,
                        video: nv,
                        audio: na,
                    })
                }
                TrackRef::Audio(_) => {
                    return Err(Error::PlaceholderOnAudio {
                        segment: seg.title.clone(),
                        name: ph.name.clone(),
                        track: ph.track,
                    })
                }
            };
            let at = ph.at.map_or(0, |l| l.frames(fps));
            let length = match ph.length {
                Some(l) => l.frames(fps),
                None => end
                    .checked_sub(at)
                    .filter(|l| *l > 0)
                    .unwrap_or_else(|| fps.frames(5.0)),
            };
            end = end.max(at + length);
            stand_ins.push((n, at, length, format!("{} (placeholder)", ph.name)));
        }
        if end == 0 {
            return Err(Error::EmptySegment {
                segment: seg.title.clone(),
            });
        }
        let kind = seg.kind.clone().unwrap_or_else(|| "Segment".to_string());
        let category = match categories.iter().position(|c| *c == kind) {
            Some(i) => i,
            None => {
                categories.push(kind);
                categories.len() - 1
            }
        };
        // V1 carries the rundown: when nothing of this segment is on it, the segment's own
        // placeholder fills it, so the assembly runs end to end.
        if !has_picture_on_v1 && !stand_ins.iter().any(|(n, ..)| *n == 1) {
            stand_ins.push((1, 0, end, format!("{} (placeholder)", seg.title)));
        }
        let colour = PALETTE[category % PALETTE.len()];
        for (n, at, length, name) in stand_ins {
            let folder = b.folder("Placeholders");
            let id = b.id();
            b.clips.push(BinClip {
                id,
                control: ids.uuid(),
                name: Some(name),
                folder: Some(folder),
                source: Source::Color {
                    rgba: format!("0x{}ff", &colour[1..]),
                },
                length: Some(length),
                probe_error: None,
            });
            video[usize::from(n) - 1].push(Placement {
                start: cursor + at,
                clip: b.clips.len() - 1,
                source_in: 0,
                length,
                segment: si,
            });
        }
        guides.push(Guide {
            position: cursor,
            length: end,
            comment: match &seg.note {
                Some(note) if !note.trim().is_empty() => format!("{}: {}", seg.title, note.trim()),
                _ => seg.title.clone(),
            },
            category,
        });
        cursor += end;
    }

    // Still pictures are as long in the bin as their longest use.
    for track in video.iter() {
        for p in track {
            let clip = &mut b.clips[p.clip];
            if matches!(
                clip.source,
                Source::File {
                    kind: MediaKind::Image,
                    ..
                }
            ) {
                clip.length = Some(clip.length.unwrap_or(0).max(p.length));
            }
        }
    }

    for (tracks, make) in [
        (&mut video, TrackRef::Video as fn(u8) -> TrackRef),
        (&mut audio, TrackRef::Audio),
    ] {
        for (i, track) in tracks.iter_mut().enumerate() {
            track.sort_by_key(|p| p.start);
            for pair in track.windows(2) {
                if pair[0].start + pair[0].length > pair[1].start {
                    return Err(Error::Overlap {
                        segment: spec.segments[pair[1].segment].title.clone(),
                        track: make(i as u8 + 1),
                    });
                }
            }
        }
    }

    // Paths relative to the project file need no root: Kdenlive and melt take them from the
    // file's own folder.
    let root = match spec.saved_in {
        Some(_) => String::new(),
        None => spec
            .project_folder
            .clone()
            .or_else(|| spec.media_root.clone())
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default(),
    };

    Ok(Project {
        profile,
        output: spec.output,
        title: spec.title.clone(),
        root,
        project_folder: spec.project_folder.as_ref().map(|p| match &spec.saved_in {
            Some(saved_in) => written_path(p, saved_in),
            None => p.to_string_lossy().into_owned(),
        }),
        folders: b.folders,
        sequence_folder,
        sequence_id,
        sequence_uuid,
        clips: b.clips,
        video,
        audio,
        guides,
        categories,
        total: cursor,
        warnings: b.warnings,
    })
}

/// `path` as the project file in `saved_in` should name it: relative to that folder
/// (`../media/a.mov`), or the full path when the two have nothing in common but `/` or either
/// isn't a plain absolute path.
pub(crate) fn written_path(path: &Path, saved_in: &Path) -> String {
    relative_to(path, saved_in)
        .unwrap_or_else(|| path.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

fn relative_to(path: &Path, base: &Path) -> Option<PathBuf> {
    use std::path::Component;
    let plain = |p: &Path| -> Option<Vec<std::ffi::OsString>> {
        if !p.is_absolute() {
            return None;
        }
        let mut parts = Vec::new();
        for c in p.components() {
            match c {
                Component::Normal(n) => parts.push(n.to_os_string()),
                Component::RootDir | Component::CurDir => {}
                Component::Prefix(_) | Component::ParentDir => return None,
            }
        }
        Some(parts)
    };
    let (path, base) = (plain(path)?, plain(base)?);
    let common = path.iter().zip(&base).take_while(|(a, b)| a == b).count();
    if common == 0 {
        return None;
    }
    let mut out = PathBuf::new();
    for _ in common..base.len() {
        out.push("..");
    }
    for part in &path[common..] {
        out.push(part);
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::written_path;
    use std::path::Path;

    #[test]
    fn paths_are_written_from_the_project_file_folder() {
        let at = Path::new("/nas/mcm/main/sunday/E012_advent");
        let w = |p: &str| written_path(Path::new(p), at);
        assert_eq!(
            w("/nas/mcm/main/sunday/E012_advent/media/a.mov"),
            "media/a.mov"
        );
        assert_eq!(
            w("/nas/mcm/main/sunday/E012_advent/project/cache"),
            "project/cache"
        );
        assert_eq!(
            w("/nas/mcm/main/shoots/2026/2026-12-05_x/A-cam/A001/C0001.MP4"),
            "../../shoots/2026/2026-12-05_x/A-cam/A001/C0001.MP4"
        );
        assert_eq!(w("/nas/mcm/main/sunday/E012_advent"), ".");
        // Nothing in common but `/`: the full path.
        assert_eq!(w("/home/ed/Downloads/x.mov"), "/home/ed/Downloads/x.mov");
        // Not plain absolute paths: as given.
        assert_eq!(w("clips/a.mov"), "clips/a.mov");
        assert_eq!(w("/nas/mcm/../x.mov"), "/nas/mcm/../x.mov");
    }
}
