//! Writes a laid-out [`Project`] as Kdenlive's MLT XML, in the layout Kdenlive 26.04 saves.

use crate::build::{BinClip, Ids, Placement, Project, Source, PALETTE};
use crate::probe::MediaKind;
use crate::KDENLIVE_VERSION;
use serde_json::json;
use std::collections::HashMap;
use std::fmt::Display;
use uuid::Uuid;

/// Kdenlive marks the filters and transitions it adds itself with this.
const INTERNAL: &str = "237";

struct Xml {
    out: String,
    depth: usize,
}

/// Escapes text for XML; quotes only matter inside attributes.
fn escape(text: &str, attribute: bool) -> String {
    let mut s = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => s.push_str("&amp;"),
            '<' => s.push_str("&lt;"),
            '>' => s.push_str("&gt;"),
            '"' if attribute => s.push_str("&quot;"),
            _ => s.push(c),
        }
    }
    s
}

impl Xml {
    fn tag(&mut self, name: &str, attrs: &[(&str, String)], close: bool) {
        self.out.push_str(&" ".repeat(self.depth));
        self.out.push('<');
        self.out.push_str(name);
        for (k, v) in attrs {
            self.out.push_str(&format!(" {k}=\"{}\"", escape(v, true)));
        }
        self.out.push_str(if close { "/>\n" } else { ">\n" });
        if !close {
            self.depth += 1;
        }
    }

    fn open(&mut self, name: &str, attrs: &[(&str, String)]) {
        self.tag(name, attrs, false);
    }

    fn empty(&mut self, name: &str, attrs: &[(&str, String)]) {
        self.tag(name, attrs, true);
    }

    fn close(&mut self, name: &str) {
        self.depth -= 1;
        self.out
            .push_str(&format!("{}</{name}>\n", " ".repeat(self.depth)));
    }

    fn prop(&mut self, name: &str, value: impl Display) {
        let value = value.to_string();
        let pad = " ".repeat(self.depth);
        if value.is_empty() {
            self.out
                .push_str(&format!("{pad}<property name=\"{name}\"/>\n"));
        } else {
            self.out.push_str(&format!(
                "{pad}<property name=\"{name}\">{}</property>\n",
                escape(&value, false)
            ));
        }
    }

    fn props(&mut self, list: &[(&str, &str)]) {
        for (k, v) in list {
            self.prop(k, v);
        }
    }
}

fn braced(u: Uuid) -> String {
    format!("{{{u}}}")
}

fn a(k: &'static str, v: impl Display) -> (&'static str, String) {
    (k, v.to_string())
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

fn clip_element(
    x: &mut Xml,
    names: &mut Names,
    clip: &BinClip,
    usage: Use,
    fps: crate::Fps,
) -> String {
    let last = clip.length.map(|l| l.saturating_sub(1));
    let folder = clip.folder.map_or("-1".to_string(), |f| f.to_string());
    let (element, id) = match &clip.source {
        Source::File {
            kind: MediaKind::Image,
            ..
        }
        | Source::Color { .. } => ("producer", names.next("producer")),
        Source::File { .. } => ("chain", names.next("chain")),
    };
    let mut attrs = vec![];
    if let Some(last) = last {
        attrs.push(a("id", &id));
        attrs.push(a("in", 0));
        attrs.push(a("out", last));
    } else {
        attrs.push(a("id", &id));
    }
    x.open(element, &attrs);
    if let Some(len) = clip.length {
        x.prop("length", len);
    }
    x.prop("eof", "pause");
    match &clip.source {
        Source::File { resource, kind } => {
            x.prop("resource", resource);
            match kind {
                MediaKind::Image => {
                    x.props(&[
                        ("ttl", "25"),
                        ("aspect_ratio", "1"),
                        ("mlt_service", "qimage"),
                    ]);
                }
                _ => {
                    x.props(&[("mlt_service", "avformat-novalidate"), ("seekable", "1")]);
                    if *kind == MediaKind::Audio {
                        x.prop("video_index", -1);
                    }
                    if *kind == MediaKind::Video {
                        x.prop("audio_index", -1);
                    }
                }
            }
        }
        Source::Color { rgba } => {
            x.prop("resource", rgba);
            x.props(&[
                ("aspect_ratio", "1"),
                ("mlt_service", "color"),
                ("mlt_image_format", "rgba"),
            ]);
        }
    }
    if let Some(name) = &clip.name {
        x.prop("kdenlive:clipname", name);
    }
    if let Some(len) = clip.length {
        x.prop("kdenlive:duration", fps.timecode(len));
    }
    x.prop("kdenlive:folderid", folder);
    x.prop("kdenlive:id", clip.id);
    x.prop("kdenlive:control_uuid", braced(clip.control));
    x.prop("kdenlive:clip_type", 0);
    match usage {
        Use::VideoTrack if clip.has_audio() => x.prop("set.test_audio", 1),
        Use::AudioTrack => x.prop("set.test_image", 1),
        _ => {}
    }
    x.close(element);
    id
}

fn playlist(x: &mut Xml, id: &str, audio: bool, entries: &[(u64, &str, &Placement, u32)]) {
    if !audio && entries.is_empty() {
        x.empty("playlist", &[a("id", id)]);
        return;
    }
    x.open("playlist", &[a("id", id)]);
    if audio {
        x.prop("kdenlive:audio_track", 1);
    }
    let mut at = 0;
    for (start, producer, p, bin_id) in entries {
        if *start > at {
            x.empty("blank", &[a("length", start - at)]);
        }
        x.open(
            "entry",
            &[
                a("in", p.source_in),
                a("out", p.source_in + p.length - 1),
                a("producer", producer),
            ],
        );
        x.prop("kdenlive:id", bin_id);
        x.close("entry");
        at = start + p.length;
    }
    x.close("playlist");
}

fn audio_filters(x: &mut Xml, names: &mut Names, with_level: bool) {
    x.open("filter", &[a("id", names.next("filter"))]);
    x.props(&[
        ("window", "75"),
        ("max_gain", "20dB"),
        ("channel_mask", "-1"),
        ("mlt_service", "volume"),
    ]);
    x.props(&[("internal_added", INTERNAL), ("disable", "1")]);
    x.close("filter");
    x.open("filter", &[a("id", names.next("filter"))]);
    x.props(&[
        ("channel", "-1"),
        ("mlt_service", "panner"),
        ("internal_added", INTERNAL),
        ("start", "0.5"),
    ]);
    x.prop("disable", 1);
    x.close("filter");
    if with_level {
        x.open("filter", &[a("id", names.next("filter"))]);
        x.props(&[
            ("iec_scale", "0"),
            ("mlt_service", "audiolevel"),
            ("internal_added", INTERNAL),
            ("dbpeak", "1"),
        ]);
        x.prop("disable", 1);
        x.close("filter");
    }
}

pub(crate) fn write(p: &Project, ids: &mut Ids) -> String {
    let fps = p.profile.fps;
    let mut x = Xml {
        out: String::from("<?xml version='1.0' encoding='utf-8'?>\n"),
        depth: 0,
    };
    let mut names = Names::default();
    let last = p.total.max(1) - 1;
    let seq = braced(p.sequence_uuid);
    let (na, nv) = (p.audio.len(), p.video.len());

    x.open(
        "mlt",
        &[
            a("LC_NUMERIC", "C"),
            a("producer", "main_bin"),
            a("root", &p.root),
            a("title", &p.title),
            a("version", "7.38.0"),
        ],
    );
    let pr = &p.profile;
    x.empty(
        "profile",
        &[
            a("colorspace", pr.colorspace),
            a("description", &pr.description),
            a("display_aspect_den", pr.height / gcd(pr.width, pr.height)),
            a("display_aspect_num", pr.width / gcd(pr.width, pr.height)),
            a("frame_rate_den", fps.den),
            a("frame_rate_num", fps.num),
            a("height", pr.height),
            a("progressive", 1),
            a("sample_aspect_den", 1),
            a("sample_aspect_num", 1),
            a("width", pr.width),
        ],
    );

    // The black background track comes first, as producer0.
    let black = names.next("producer");
    x.open("producer", &[a("id", &black), a("in", 0), a("out", last)]);
    x.props(&[
        ("length", "2147483647"),
        ("eof", "continue"),
        ("resource", "black"),
        ("aspect_ratio", "1"),
    ]);
    x.props(&[
        ("mlt_service", "color"),
        ("kdenlive:playlistid", "black_track"),
        ("mlt_image_format", "rgba"),
    ]);
    x.prop("set.test_audio", 0);
    x.close("producer");

    // Bin clips, then the copies the timeline uses.
    let mut elements: HashMap<(usize, Use), String> = HashMap::new();
    for (i, clip) in p.clips.iter().enumerate() {
        let id = clip_element(&mut x, &mut names, clip, Use::Bin, fps);
        elements.insert((i, Use::Bin), id);
    }
    for (tracks, usage) in [(&p.video, Use::VideoTrack), (&p.audio, Use::AudioTrack)] {
        for placement in tracks.iter().flatten() {
            if let std::collections::hash_map::Entry::Vacant(slot) =
                elements.entry((placement.clip, usage))
            {
                slot.insert(clip_element(
                    &mut x,
                    &mut names,
                    &p.clips[placement.clip],
                    usage,
                    fps,
                ));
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
    let mut track_ids = Vec::new();
    for (is_audio, track) in &order {
        let usage = if *is_audio {
            Use::AudioTrack
        } else {
            Use::VideoTrack
        };
        let entries: Vec<(u64, &str, &Placement, u32)> = track
            .iter()
            .map(|pl| {
                (
                    pl.start,
                    elements[&(pl.clip, usage)].as_str(),
                    pl,
                    p.clips[pl.clip].id,
                )
            })
            .collect();
        let first = names.next("playlist");
        let second = names.next("playlist");
        playlist(&mut x, &first, *is_audio, &entries);
        playlist(&mut x, &second, *is_audio, &[]);
        let tractor = names.next("tractor");
        x.open("tractor", &[a("id", &tractor), a("in", 0)]);
        if *is_audio {
            x.prop("kdenlive:audio_track", 1);
        }
        x.props(&[
            ("kdenlive:trackheight", "75"),
            ("kdenlive:timeline_active", "1"),
            ("kdenlive:collapsed", "0"),
        ]);
        x.props(&[("kdenlive:thumbs_format", ""), ("kdenlive:audio_rec", "")]);
        let hide = if *is_audio { "video" } else { "audio" };
        x.empty("track", &[a("hide", hide), a("producer", &first)]);
        x.empty("track", &[a("hide", hide), a("producer", &second)]);
        if *is_audio {
            audio_filters(&mut x, &mut names, true);
        }
        x.close("tractor");
        track_ids.push(tractor);
    }

    // The timeline (sequence).
    let guides: Vec<_> = p
        .guides
        .iter()
        .map(|g| json!({"comment": g.comment, "pos": g.position, "type": g.category, "duration": g.length}))
        .collect();
    let tracks_count = na + nv;
    x.open("tractor", &[a("id", &seq), a("in", 0), a("out", last)]);
    x.prop("kdenlive:uuid", &seq);
    x.prop("kdenlive:clipname", &p.title);
    x.props(&[
        ("kdenlive:sequenceproperties.hasAudio", "1"),
        ("kdenlive:sequenceproperties.hasVideo", "1"),
    ]);
    x.prop("kdenlive:sequenceproperties.activeTrack", na);
    x.prop("kdenlive:sequenceproperties.tracksCount", tracks_count);
    x.prop("kdenlive:sequenceproperties.documentuuid", &seq);
    x.prop("kdenlive:control_uuid", &seq);
    x.prop("kdenlive:duration", fps.timecode(p.total.max(1)));
    x.prop("kdenlive:maxduration", p.total.max(1));
    x.prop("kdenlive:producer_type", 17);
    x.prop("kdenlive:id", p.sequence_id);
    x.prop("kdenlive:clip_type", 0);
    x.prop("kdenlive:file_size", 0);
    x.prop("kdenlive:folderid", p.sequence_folder);
    x.prop("kdenlive:sequenceproperties.audioTarget", na as i64 - 1);
    x.props(&[
        ("kdenlive:sequenceproperties.disablepreview", "0"),
        ("kdenlive:sequenceproperties.position", "0"),
    ]);
    x.prop("kdenlive:sequenceproperties.scrollPos", 0);
    x.prop("kdenlive:sequenceproperties.tracks", tracks_count);
    x.prop("kdenlive:sequenceproperties.verticalzoom", 1);
    x.prop("kdenlive:sequenceproperties.videoTarget", na);
    x.props(&[
        ("kdenlive:sequenceproperties.zonein", "0"),
        ("kdenlive:sequenceproperties.zoneout", "75"),
    ]);
    x.prop("kdenlive:sequenceproperties.zoom", 8);
    x.prop("kdenlive:sequenceproperties.groups", "[\n]\n");
    x.prop("kdenlive:sequenceproperties.guides", pretty(&guides));
    x.empty("track", &[a("producer", &black)]);
    for id in &track_ids {
        x.empty("track", &[a("producer", id)]);
    }
    for (i, (is_audio, _)) in order.iter().enumerate() {
        x.open("transition", &[a("id", names.next("transition"))]);
        x.prop("a_track", 0);
        x.prop("b_track", i + 1);
        if *is_audio {
            x.props(&[
                ("mlt_service", "mix"),
                ("kdenlive_id", "mix"),
                ("internal_added", INTERNAL),
            ]);
            x.props(&[
                ("always_active", "1"),
                ("accepts_blanks", "1"),
                ("sum", "1"),
            ]);
        } else {
            x.props(&[
                ("compositing", "0"),
                ("distort", "0"),
                ("rotate_center", "0"),
            ]);
            x.props(&[
                ("mlt_service", "qtblend"),
                ("kdenlive_id", "qtblend"),
                ("internal_added", INTERNAL),
            ]);
            x.prop("always_active", 1);
        }
        x.close("transition");
    }
    audio_filters(&mut x, &mut names, false);
    x.close("tractor");

    // The bin: folders, project settings, then every clip and the sequence.
    let categories: Vec<_> = p
        .categories
        .iter()
        .enumerate()
        .map(|(i, c)| json!({"color": PALETTE[i % PALETTE.len()], "comment": c, "index": i}))
        .collect();
    x.open("playlist", &[a("id", "main_bin")]);
    let mut folders: Vec<_> = p.folders.iter().collect();
    folders.sort_by_key(|(id, _)| *id);
    for (id, name) in folders {
        x.prop(&format!("kdenlive:folder.-1.{id}"), name);
    }
    x.prop("kdenlive:sequenceFolder", p.sequence_folder);
    let dp = |k: &str| format!("kdenlive:docproperties.{k}");
    x.prop(&dp("audioChannels"), 2);
    x.prop(&dp("binsort"), 0);
    x.prop(&dp("documentid"), ids.document_id());
    for k in ["enableTimelineZone", "enableexternalproxy", "enableproxy"] {
        x.prop(&dp(k), 0);
    }
    x.prop(&dp("externalproxyparams"), "");
    x.prop(&dp("generateimageproxy"), 0);
    x.prop(&dp("generateproxy"), 0);
    x.prop(&dp("guidesCategories"), pretty(&categories));
    x.prop(&dp("kdenliveversion"), KDENLIVE_VERSION);
    x.prop(&dp("previewextension"), "");
    x.prop(&dp("previewparameters"), "");
    x.prop(&dp("profile"), &p.profile.name);
    x.prop(&dp("proxyextension"), "");
    x.prop(&dp("proxyimageminsize"), 2000);
    x.prop(&dp("proxyimagesize"), 800);
    x.prop(&dp("proxyminsize"), 1000);
    x.prop(&dp("proxyparams"), "");
    x.prop(&dp("proxyresize"), 640);
    x.prop(&dp("seekOffset"), 30000);
    x.prop(&dp("sessionid"), braced(ids.uuid()));
    x.prop(&dp("uuid"), &seq);
    x.prop(&dp("version"), "1.1");
    x.prop("kdenlive:expandedFolders", "");
    x.prop("kdenlive:binZoom", 4);
    x.prop("kdenlive:extraBins", "project_bin:-1:0");
    x.prop("kdenlive:documentnotes", "");
    x.prop("kdenlive:documentnotesversion", 2);
    x.prop(&dp("opensequences"), &seq);
    x.prop(&dp("activetimeline"), &seq);
    x.prop("xml_retain", 1);
    for (i, clip) in p.clips.iter().enumerate() {
        let id = &elements[&(i, Use::Bin)];
        match clip.length {
            Some(len) => x.empty(
                "entry",
                &[a("in", 0), a("out", len.max(1) - 1), a("producer", id)],
            ),
            None => x.empty("entry", &[a("producer", id)]),
        }
    }
    x.empty("entry", &[a("in", 0), a("out", last), a("producer", &seq)]);
    x.close("playlist");

    // What melt plays: the timeline.
    x.open(
        "tractor",
        &[a("id", names.next("tractor")), a("in", 0), a("out", last)],
    );
    x.prop("kdenlive:projectTractor", 1);
    x.empty("track", &[a("in", 0), a("out", last), a("producer", &seq)]);
    x.close("tractor");
    x.close("mlt");
    x.out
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
