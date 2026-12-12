//! Writes a laid-out [`Project`] as Kdenlive's MLT XML. The layout itself, with every setting
//! that is the same in each project, is the template `templates/base.kdenlive.xml`, and each
//! output's export settings are in `templates/<output>.kdenlive.xml`; this file only works out
//! the parts that come from the rundown: element ids, clips, tracks and guides.

use crate::build::{BinClip, Ids, Placement, Project, Source, PALETTE};
use crate::probe::MediaKind;
use crate::spec::Output;
use crate::KDENLIVE_VERSION;
use askama::Template;
use serde_json::json;
use std::collections::HashMap;
use uuid::Uuid;

/// One template per [`Output`], named after it; both extend `base.kdenlive.xml`.
#[derive(Template)]
#[template(path = "long_form.kdenlive.xml")]
struct LongForm<'a>(File<'a>);

#[derive(Template)]
#[template(path = "short.kdenlive.xml")]
struct Short<'a>(File<'a>);

impl<'a> std::ops::Deref for LongForm<'a> {
    type Target = File<'a>;
    fn deref(&self) -> &File<'a> {
        &self.0
    }
}

impl<'a> std::ops::Deref for Short<'a> {
    type Target = File<'a>;
    fn deref(&self) -> &File<'a> {
        &self.0
    }
}

/// What the templates fill in.
struct File<'a> {
    root: &'a str,
    title: &'a str,
    profile: ProfileView<'a>,
    black: String,
    /// Frames, the last one of the timeline.
    last: u64,
    total: u64,
    duration: String,
    clips: Vec<ClipView>,
    tracks: Vec<TrackView>,
    seq: String,
    audio_tracks: usize,
    audio_target: i64,
    sequence_id: u32,
    sequence_folder: u32,
    sequence_filters: [String; 2],
    guides: String,
    folders: Vec<(u32, &'a str)>,
    document_id: u128,
    /// Where Kdenlive keeps this project's cache: `<project folder>/<document id>`.
    storage_folder: Option<String>,
    categories: String,
    kdenlive_version: &'a str,
    template_version: u32,
    session_id: String,
    project_tractor: String,
}

struct ProfileView<'a> {
    name: &'a str,
    description: &'a str,
    colorspace: u32,
    width: u32,
    height: u32,
    aspect_num: u32,
    aspect_den: u32,
    fps_num: u32,
    fps_den: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    AudioVideo,
    Audio,
    Video,
    Image,
    Color,
}

/// One clip element: the bin's copy, or the one a video or audio track uses.
struct ClipView {
    element: &'static str,
    id: String,
    /// Listed in the bin (the others are the tracks' copies).
    bin: bool,
    length: Option<u64>,
    out: u64,
    resource: String,
    kind: Kind,
    name: Option<String>,
    duration: Option<String>,
    folder: String,
    bin_id: u32,
    control: String,
    test_audio: bool,
    test_image: bool,
}

struct TrackView {
    audio: bool,
    first: String,
    second: String,
    tractor: String,
    /// The volume, pan and level filters every audio track has.
    filters: [String; 3],
    transition: String,
    entries: Vec<EntryView>,
}

struct EntryView {
    /// The gap before it.
    blank: u64,
    source_in: u64,
    source_out: u64,
    producer: String,
    bin_id: u32,
}

/// Escapes text for the template: `&`, `<` and `>` everywhere, and `"` because the template
/// puts values inside double-quoted attributes too (askama.toml picks this for `.xml`).
#[derive(Clone, Copy)]
pub(crate) struct Xml;

impl askama::filters::Escaper for Xml {
    fn write_escaped_str<W: std::fmt::Write>(&self, mut dest: W, text: &str) -> std::fmt::Result {
        for c in text.chars() {
            match c {
                '&' => dest.write_str("&amp;")?,
                '<' => dest.write_str("&lt;")?,
                '>' => dest.write_str("&gt;")?,
                '"' => dest.write_str("&quot;")?,
                _ => dest.write_char(c)?,
            }
        }
        Ok(())
    }
}

fn braced(u: Uuid) -> String {
    format!("{{{u}}}")
}

/// Element ids, numbered per element type the way Kdenlive numbers them.
#[derive(Default)]
struct Names(HashMap<&'static str, u32>);

impl Names {
    fn next(&mut self, kind: &'static str) -> String {
        let n = self.0.entry(kind).or_insert(0);
        *n += 1;
        format!("{kind}{}", *n - 1)
    }
}

/// Which copy of a bin clip a timeline entry uses.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Use {
    Bin,
    VideoTrack,
    AudioTrack,
}

fn clip_view(names: &mut Names, clip: &BinClip, usage: Use, fps: crate::Fps) -> ClipView {
    let (element, kind, resource) = match &clip.source {
        Source::File { resource, kind } => {
            let kind = match kind {
                MediaKind::AudioVideo => Kind::AudioVideo,
                MediaKind::Audio => Kind::Audio,
                MediaKind::Video => Kind::Video,
                MediaKind::Image => Kind::Image,
            };
            let element = if kind == Kind::Image {
                "producer"
            } else {
                "chain"
            };
            (element, kind, resource.clone())
        }
        Source::Color { rgba } => ("producer", Kind::Color, rgba.clone()),
    };
    ClipView {
        element,
        id: names.next(element),
        bin: usage == Use::Bin,
        length: clip.length,
        out: clip.length.map_or(0, |l| l.saturating_sub(1)),
        resource,
        kind,
        name: clip.name.clone(),
        duration: clip.length.map(|l| fps.timecode(l)),
        folder: clip.folder.map_or("-1".to_string(), |f| f.to_string()),
        bin_id: clip.id,
        control: braced(clip.control),
        test_audio: usage == Use::VideoTrack && clip.has_audio(),
        test_image: usage == Use::AudioTrack,
    }
}

fn audio_filters<const N: usize>(names: &mut Names) -> [String; N] {
    std::array::from_fn(|_| names.next("filter"))
}

pub(crate) fn write(p: &Project, ids: &mut Ids) -> Result<String, askama::Error> {
    let fps = p.profile.fps;
    let mut names = Names::default();
    let total = p.total.max(1);
    let seq = braced(p.sequence_uuid);
    let pr = &p.profile;
    let g = gcd(pr.width, pr.height);

    // The black background track comes first, as producer0.
    let black = names.next("producer");

    // Bin clips, then the copies the timeline uses.
    let mut clips = Vec::new();
    let mut elements: HashMap<(usize, Use), String> = HashMap::new();
    for (i, clip) in p.clips.iter().enumerate() {
        let view = clip_view(&mut names, clip, Use::Bin, fps);
        elements.insert((i, Use::Bin), view.id.clone());
        clips.push(view);
    }
    for (tracks, usage) in [(&p.video, Use::VideoTrack), (&p.audio, Use::AudioTrack)] {
        for placement in tracks.iter().flatten() {
            if let std::collections::hash_map::Entry::Vacant(slot) =
                elements.entry((placement.clip, usage))
            {
                let view = clip_view(&mut names, &p.clips[placement.clip], usage, fps);
                slot.insert(view.id.clone());
                clips.push(view);
            }
        }
    }

    // Tracks, bottom to top: A4 … A1, then V1 … V2.
    let order: Vec<(bool, &Vec<Placement>)> = p
        .audio
        .iter()
        .rev()
        .map(|t| (true, t))
        .chain(p.video.iter().map(|t| (false, t)))
        .collect();
    let mut tracks = Vec::new();
    for (audio, track) in &order {
        let usage = if *audio {
            Use::AudioTrack
        } else {
            Use::VideoTrack
        };
        let mut at = 0;
        let entries = track
            .iter()
            .map(|pl| {
                let entry = EntryView {
                    blank: pl.start.saturating_sub(at),
                    source_in: pl.source_in,
                    source_out: pl.source_in + pl.length - 1,
                    producer: elements[&(pl.clip, usage)].clone(),
                    bin_id: p.clips[pl.clip].id,
                };
                at = pl.start + pl.length;
                entry
            })
            .collect();
        let first = names.next("playlist");
        let second = names.next("playlist");
        let tractor = names.next("tractor");
        let filters = if *audio {
            audio_filters(&mut names)
        } else {
            Default::default()
        };
        tracks.push(TrackView {
            audio: *audio,
            first,
            second,
            tractor,
            filters,
            transition: String::new(),
            entries,
        });
    }
    for t in &mut tracks {
        t.transition = names.next("transition");
    }
    let sequence_filters = audio_filters(&mut names);

    let guides: Vec<_> = p
        .guides
        .iter()
        .map(|g| json!({"comment": g.comment, "pos": g.position, "type": g.category, "duration": g.length}))
        .collect();
    let categories: Vec<_> = p
        .categories
        .iter()
        .enumerate()
        .map(|(i, c)| json!({"color": PALETTE[i % PALETTE.len()], "comment": c, "index": i}))
        .collect();
    let mut folders: Vec<_> = p.folders.iter().map(|(id, n)| (*id, n.as_str())).collect();
    folders.sort_by_key(|(id, _)| *id);

    let document_id = ids.document_id();
    let file = File {
        root: &p.root,
        title: &p.title,
        profile: ProfileView {
            name: &pr.name,
            description: &pr.description,
            colorspace: pr.colorspace,
            width: pr.width,
            height: pr.height,
            aspect_num: pr.width / g,
            aspect_den: pr.height / g,
            fps_num: fps.num,
            fps_den: fps.den,
        },
        black,
        last: total - 1,
        total,
        duration: fps.timecode(total),
        clips,
        tracks,
        seq,
        audio_tracks: p.audio.len(),
        audio_target: p.audio.len() as i64 - 1,
        sequence_id: p.sequence_id,
        sequence_folder: p.sequence_folder,
        sequence_filters,
        guides: pretty(&guides),
        folders,
        document_id,
        storage_folder: p
            .project_folder
            .as_ref()
            .map(|f| format!("{}/{document_id}", f.trim_end_matches('/'))),
        categories: pretty(&categories),
        kdenlive_version: KDENLIVE_VERSION,
        template_version: crate::TEMPLATE_VERSION,
        session_id: braced(ids.uuid()),
        project_tractor: names.next("tractor"),
    };
    let rendered = match p.output {
        Output::LongForm => LongForm(file).render(),
        Output::Short => Short(file).render(),
    };
    let mut xml = rendered?;
    if !xml.ends_with('\n') {
        xml.push('\n');
    }
    Ok(xml)
}

/// Pretty JSON with a trailing newline, as Kdenlive writes it.
fn pretty(v: &[serde_json::Value]) -> String {
    if v.is_empty() {
        return "[\n]\n".to_string();
    }
    format!("{}\n", serde_json::to_string_pretty(v).unwrap_or_default())
}

fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 {
        a.max(1)
    } else {
        gcd(b, a % b)
    }
}
