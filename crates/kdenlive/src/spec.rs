//! What a starter project should hold. Read it from YAML with [`Spec::from_yaml`], or build it
//! in code (the calendar app fills it from a video's segments and assets).

use crate::time::Length;
use serde::Deserialize;
use std::fmt;
use std::path::PathBuf;

/// A whole starter project.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spec {
    /// Shown as the timeline (sequence) name.
    pub title: String,
    /// What the video is for, which picks the template (`templates/<output>.kdenlive.xml`):
    /// its export settings and its default profile.
    #[serde(default)]
    pub output: Output,
    /// A Kdenlive profile name; see [`crate::Profile::names`]. Default: the output's
    /// ([`Output::default_profile`]).
    #[serde(default)]
    pub profile: Option<String>,
    /// Asset paths that aren't absolute are taken from here (the NAS mount, for example).
    #[serde(default)]
    pub media_root: Option<PathBuf>,
    /// The project folder Kdenlive keeps its cache and proxies under. The command-line tool
    /// uses the output file's folder when this is left out.
    #[serde(default)]
    pub project_folder: Option<PathBuf>,
    /// The folder the `.kdenlive` file will be saved in. When given, files and the project
    /// folder are written relative to it and the project names no fixed root, so it opens
    /// from wherever that folder ends up (Kdenlive and melt both take paths from the
    /// project file's own folder then). A file with no folder in common with it besides `/`
    /// keeps its full path. The command-line tool uses the output file's folder.
    #[serde(default)]
    pub saved_in: Option<PathBuf>,
    #[serde(default)]
    pub tracks: Tracks,
    /// The rundown, in order. Each segment starts where the one before it ends.
    #[serde(default)]
    pub segments: Vec<Segment>,
    /// Files to put in the bin, whether or not a segment places them. Also where a file's
    /// length is given when it can't be probed.
    #[serde(default)]
    pub assets: Vec<Asset>,
}

/// Where the finished video goes. Each has its own template, named after it.
#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Output {
    /// A regular 16:9 YouTube video.
    #[default]
    LongForm,
    /// A vertical YouTube Short.
    Short,
}

impl Output {
    /// The output for one of the calendar's video formats (`long_form`, `short`, `live`).
    /// Anything that isn't a Short is laid out as a long-form video.
    pub fn for_format(code: &str) -> Output {
        match code {
            "short" => Output::Short,
            _ => Output::LongForm,
        }
    }

    /// The profile a project gets when the spec doesn't name one: 1080p at 23.98 fps for
    /// long-form, vertical 1080x1920 at 30 fps for Shorts.
    pub fn default_profile(self) -> &'static str {
        match self {
            Output::LongForm => "atsc_1080p_2398",
            Output::Short => "vertical_hd_30",
        }
    }
}

impl Spec {
    /// The profile name to use: the one given, or the output's.
    pub fn profile_name(&self) -> &str {
        self.profile
            .as_deref()
            .unwrap_or_else(|| self.output.default_profile())
    }

    pub fn from_yaml(text: &str) -> Result<Spec, crate::Error> {
        Ok(serde_yaml_ng::from_str(text)?)
    }
}

/// How many tracks the timeline has. V1 is the lowest video track, A1 the audio track
/// nearest the video tracks, as Kdenlive numbers them.
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Tracks {
    pub video: u8,
    pub audio: u8,
}

impl Default for Tracks {
    fn default() -> Self {
        Tracks { video: 2, audio: 4 }
    }
}

/// One part of the show: intro, song, interview, sketch, devotional, outro.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Segment {
    pub title: String,
    /// Groups segments into coloured guide categories ("song", "interview").
    #[serde(default)]
    pub kind: Option<String>,
    /// The planned running time. A segment is at least this long; clips that run past it
    /// make it longer.
    #[serde(default)]
    pub planned: Option<Length>,
    #[serde(default)]
    pub clips: Vec<Clip>,
    /// Coloured stand-ins for pictures that aren't shot or made yet, each named after what
    /// it stands for, so the editor sees where it goes.
    #[serde(default)]
    pub placeholders: Vec<Placeholder>,
    /// Added to the segment's guide, after its title: "still to come: theme music".
    #[serde(default)]
    pub note: Option<String>,
}

/// A coloured clip on a video track standing in for a picture that doesn't exist yet.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Placeholder {
    /// What it stands for; the clip is called "<name> (placeholder)".
    pub name: String,
    /// `V1`, `V2` …: a placeholder has no sound, so only video tracks.
    pub track: TrackRef,
    /// Where it starts, counted from the start of the segment. Default 0.
    #[serde(default)]
    pub at: Option<Length>,
    /// Default: the rest of the segment, or 5 seconds.
    #[serde(default)]
    pub length: Option<Length>,
}

/// One file placed on the timeline inside a segment.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Clip {
    /// The file, relative to `media_root` unless absolute.
    pub asset: PathBuf,
    /// `V1`, `V2`, `A1` … To use a video's sound too, place the same file again on an audio
    /// track.
    pub track: TrackRef,
    /// Where it starts, counted from the start of the segment. Default 0.
    #[serde(default)]
    pub at: Option<Length>,
    /// Where to start inside the file. Default 0.
    #[serde(default)]
    pub from: Option<Length>,
    /// How much of the file to use. Default: the rest of the file (for a still image, the
    /// rest of the segment, or 5 seconds).
    #[serde(default)]
    pub length: Option<Length>,
    /// The bin folder. Default: the segment's title.
    #[serde(default)]
    pub folder: Option<String>,
}

/// A file for the bin.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Asset {
    pub path: PathBuf,
    #[serde(default)]
    pub folder: Option<String>,
    /// The file's full length, used when it can't be probed (for example the NAS isn't
    /// mounted where the project is generated).
    #[serde(default)]
    pub length: Option<Length>,
}

/// A timeline track: `V1`, `V2`, `A1`, `A2` …
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TrackRef {
    Video(u8),
    Audio(u8),
}

impl TrackRef {
    pub fn parse(text: &str) -> Option<TrackRef> {
        let t = text.trim();
        let (kind, n) = t.split_at(t.char_indices().nth(1).map_or(t.len(), |(i, _)| i));
        let n: u8 = n.parse().ok().filter(|n| *n > 0)?;
        match kind {
            "V" | "v" => Some(TrackRef::Video(n)),
            "A" | "a" => Some(TrackRef::Audio(n)),
            _ => None,
        }
    }
}

impl fmt::Display for TrackRef {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            TrackRef::Video(n) => write!(f, "V{n}"),
            TrackRef::Audio(n) => write!(f, "A{n}"),
        }
    }
}

impl<'de> Deserialize<'de> for TrackRef {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        TrackRef::parse(&s).ok_or_else(|| {
            serde::de::Error::custom(format!("\"{s}\" is not a track; use V1, V2, A1, A2 …"))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_track_names() {
        assert_eq!(TrackRef::parse("V1"), Some(TrackRef::Video(1)));
        assert_eq!(TrackRef::parse("a3"), Some(TrackRef::Audio(3)));
        assert_eq!(TrackRef::parse("V0"), None);
        assert_eq!(TrackRef::parse("X1"), None);
        assert_eq!(TrackRef::parse(""), None);
    }

    #[test]
    fn reads_yaml_with_defaults() {
        let spec = Spec::from_yaml(
            "title: Test\nsegments:\n  - title: Intro\n    planned: \"0:30\"\n    clips:\n      - { asset: a.mp4, track: V1 }\n",
        )
        .unwrap();
        assert_eq!(spec.output, Output::LongForm);
        assert_eq!(spec.profile_name(), "atsc_1080p_2398");
        assert_eq!(spec.tracks, Tracks { video: 2, audio: 4 });
        assert_eq!(spec.segments[0].planned, Some(Length::Seconds(30.0)));
        assert_eq!(spec.segments[0].clips[0].track, TrackRef::Video(1));
    }

    #[test]
    fn a_short_defaults_to_vertical() {
        let spec = Spec::from_yaml("title: Test\noutput: short\n").unwrap();
        assert_eq!(spec.output, Output::Short);
        assert_eq!(spec.profile_name(), "vertical_hd_30");
        assert_eq!(Output::for_format("live"), Output::LongForm);
    }

    #[test]
    fn rejects_unknown_fields() {
        let err = Spec::from_yaml("title: Test\nsegmnts: []\n").unwrap_err();
        assert!(err.to_string().contains("segmnts"), "{err}");
    }
}
