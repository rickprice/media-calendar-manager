//! Writes Kdenlive starter projects, and reads back which files a saved project uses
//! ([`used_files`]).
//!
//! Describe the show as a [`Spec`] (from YAML with [`Spec::from_yaml`], or built in code):
//! the profile, how many tracks, the segments in running order with the clips each one uses,
//! and any extra files for the bin. [`generate`] lays the segments end to end, puts every
//! file in the bin (in folders), marks each segment with a coloured guide that spans it, and
//! fills a segment that has no picture yet with a coloured placeholder of its planned length.
//!
//! The output follows the project format of Kdenlive 26.04 (document version 1.1, used since
//! Kdenlive 23.04). Kdenlive re-reads each file when it opens the project, so file hashes and
//! sizes are left for it to fill in.

mod build;
pub mod probe;
mod read;
mod relocate;
pub mod spec;
mod time;
mod write;

pub use probe::{FfProbe, GuessProbe, MediaInfo, MediaKind, Probe};
pub use read::{used_files, ReadError};
pub use relocate::{relocate, template_version, VERSION_PROPERTY};
pub use spec::{Asset, Clip, Output, Placeholder, Segment, Spec, TrackRef, Tracks};
pub use time::{Fps, Length, Profile};

use std::path::PathBuf;

/// The Kdenlive release whose project format this crate writes.
pub const KDENLIVE_VERSION: &str = "26.04.3";

/// The version of the starter-project layout this crate writes, recorded in every project it
/// makes ([`VERSION_PROPERTY`]) so old ones can be found and upgraded ([`relocate`]). 1: full
/// paths, project in `project/` (no number recorded). 2: paths relative to the project's own
/// folder, no fixed root. Raise it whenever what a starter project holds changes in a way a
/// migration has to know about.
pub const TEMPLATE_VERSION: u32 = 2;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("could not read the project description: {0}")]
    Yaml(#[from] serde_yaml_ng::Error),
    #[error("unknown profile \"{0}\"; use one of {names}", names = Profile::names().join(", "))]
    UnknownProfile(String),
    #[error("a project needs 1 to 20 video tracks and 0 to 20 audio tracks")]
    TrackCount,
    #[error("segment \"{segment}\" uses track {track}, but the project has {video} video and {audio} audio tracks")]
    NoSuchTrack {
        segment: String,
        track: TrackRef,
        video: u8,
        audio: u8,
    },
    #[error("segment \"{segment}\" puts {path} on {track}: {reason}")]
    WrongTrack {
        segment: String,
        path: PathBuf,
        track: TrackRef,
        reason: &'static str,
    },
    #[error("segment \"{segment}\" needs the length of {path}, which isn't known ({reason}); give a clip length or list the file under assets with its length")]
    UnknownLength {
        segment: String,
        path: PathBuf,
        reason: String,
    },
    #[error("segment \"{segment}\" uses {path} past its end (the file is {frames} frames long)")]
    PastEnd {
        segment: String,
        path: PathBuf,
        frames: u64,
    },
    #[error("segment \"{segment}\" puts the placeholder \"{name}\" on {track}; placeholders have no sound, so they go on video tracks")]
    PlaceholderOnAudio {
        segment: String,
        name: String,
        track: TrackRef,
    },
    #[error("segment \"{segment}\" has no length: give it a planned length or a clip")]
    EmptySegment { segment: String },
    #[error("the project template couldn't be filled in: {0}")]
    Template(#[from] askama::Error),
    #[error("segment \"{segment}\": two clips overlap on {track}")]
    Overlap { segment: String, track: TrackRef },
}

/// Settings that don't belong in the project description.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Number the uuids 1, 2, 3 … and use a fixed document id, so the same input always
    /// gives the same file. For tests.
    pub fixed_ids: bool,
}

/// A generated project.
#[derive(Debug, Clone)]
pub struct Generated {
    /// The whole `.kdenlive` file.
    pub xml: String,
    /// Files that couldn't be probed. The project still opens; Kdenlive asks where a
    /// missing file is.
    pub warnings: Vec<String>,
}

/// Builds the whole `.kdenlive` file.
pub fn generate(spec: &Spec, probe: &dyn Probe, options: &Options) -> Result<Generated, Error> {
    let mut ids = build::Ids::new(options.fixed_ids);
    let project = build::build(spec, probe, &mut ids)?;
    let xml = write::write(&project, &mut ids)?;
    Ok(Generated {
        xml,
        warnings: project.warnings,
    })
}
