//! Finding out what a media file holds and how long it runs.

use serde::Deserialize;
use std::path::Path;
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    /// Picture and sound.
    AudioVideo,
    /// Picture without sound.
    Video,
    /// Sound only (music, voice-over).
    Audio,
    /// A still picture (logo, photo).
    Image,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MediaInfo {
    pub kind: MediaKind,
    /// Running time; `None` for a still image or when it isn't known.
    pub seconds: Option<f64>,
}

/// Something that can look at a media file.
pub trait Probe {
    fn probe(&self, path: &Path) -> Result<MediaInfo, String>;
}

/// Reads the file with `ffprobe`.
pub struct FfProbe;

/// Guesses from the file name alone and knows no lengths, for when the files aren't
/// reachable from where the project is generated. Lengths then come from the spec's
/// `assets` list.
pub struct GuessProbe;

const AUDIO_EXTS: [&str; 11] = [
    "wav", "mp3", "flac", "ogg", "oga", "m4a", "aac", "opus", "aif", "aiff", "wma",
];
const IMAGE_EXTS: [&str; 10] = [
    "png", "jpg", "jpeg", "gif", "bmp", "tif", "tiff", "webp", "svg", "exr",
];

/// What the file name suggests.
pub fn kind_from_name(path: &Path) -> MediaKind {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if AUDIO_EXTS.contains(&ext.as_str()) {
        MediaKind::Audio
    } else if IMAGE_EXTS.contains(&ext.as_str()) {
        MediaKind::Image
    } else {
        MediaKind::AudioVideo
    }
}

impl Probe for GuessProbe {
    fn probe(&self, path: &Path) -> Result<MediaInfo, String> {
        Ok(MediaInfo {
            kind: kind_from_name(path),
            seconds: None,
        })
    }
}

#[derive(Deserialize)]
struct FfOutput {
    #[serde(default)]
    streams: Vec<FfStream>,
    format: Option<FfFormat>,
}

#[derive(Deserialize)]
struct FfStream {
    codec_type: Option<String>,
    #[serde(default)]
    disposition: Option<FfDisposition>,
}

#[derive(Deserialize)]
struct FfDisposition {
    #[serde(default)]
    attached_pic: u8,
}

#[derive(Deserialize)]
struct FfFormat {
    format_name: Option<String>,
    duration: Option<String>,
}

impl Probe for FfProbe {
    fn probe(&self, path: &Path) -> Result<MediaInfo, String> {
        if !path.is_file() {
            return Err("file not found".to_string());
        }
        let out = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-print_format",
                "json",
                "-show_format",
                "-show_streams",
            ])
            .arg(path)
            .output()
            .map_err(|e| format!("could not run ffprobe: {e}"))?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
        }
        let parsed: FfOutput = serde_json::from_slice(&out.stdout)
            .map_err(|e| format!("unexpected ffprobe output: {e}"))?;
        Ok(read_ffprobe(&parsed))
    }
}

fn read_ffprobe(p: &FfOutput) -> MediaInfo {
    let is = |t: &str| {
        p.streams.iter().any(|s| {
            s.codec_type.as_deref() == Some(t)
                && s.disposition.as_ref().is_none_or(|d| d.attached_pic == 0)
        })
    };
    let (video, audio) = (is("video"), is("audio"));
    let format = p.format.as_ref();
    let still = format
        .and_then(|f| f.format_name.as_deref())
        .is_some_and(|n| n.contains("image2") || n.ends_with("_pipe"));
    let seconds = format
        .and_then(|f| f.duration.as_deref())
        .and_then(|d| d.parse::<f64>().ok())
        .filter(|s| s.is_finite() && *s > 0.0);
    let kind = match (video, audio) {
        (true, _) if still && !audio => MediaKind::Image,
        (true, true) => MediaKind::AudioVideo,
        (true, false) => MediaKind::Video,
        (false, _) => MediaKind::Audio,
    };
    MediaInfo {
        kind,
        seconds: if kind == MediaKind::Image {
            None
        } else {
            seconds
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(json: &str) -> MediaInfo {
        read_ffprobe(&serde_json::from_str(json).unwrap())
    }

    #[test]
    fn reads_ffprobe_json() {
        let av = parse(
            r#"{"streams":[{"codec_type":"video"},{"codec_type":"audio"}],"format":{"format_name":"mov,mp4","duration":"12.5"}}"#,
        );
        assert_eq!(
            av,
            MediaInfo {
                kind: MediaKind::AudioVideo,
                seconds: Some(12.5)
            }
        );
        let song = parse(
            r#"{"streams":[{"codec_type":"audio"},{"codec_type":"video","disposition":{"attached_pic":1}}],"format":{"format_name":"mp3","duration":"200"}}"#,
        );
        assert_eq!(song.kind, MediaKind::Audio);
        let logo =
            parse(r#"{"streams":[{"codec_type":"video"}],"format":{"format_name":"png_pipe"}}"#);
        assert_eq!(
            logo,
            MediaInfo {
                kind: MediaKind::Image,
                seconds: None
            }
        );
        // A Sony XDCAM card clip: picture and four sound channels in one MXF.
        let xdcam = parse(
            r#"{"streams":[{"codec_type":"video"},{"codec_type":"audio"},{"codec_type":"audio"},{"codec_type":"audio"},{"codec_type":"audio"}],"format":{"format_name":"mxf","duration":"61.04"}}"#,
        );
        assert_eq!(
            xdcam,
            MediaInfo {
                kind: MediaKind::AudioVideo,
                seconds: Some(61.04)
            }
        );
        // Panasonic P2 keeps picture and sound in separate MXF files.
        let p2 = parse(
            r#"{"streams":[{"codec_type":"video"}],"format":{"format_name":"mxf","duration":"8"}}"#,
        );
        assert_eq!(p2.kind, MediaKind::Video);
        let p2_sound = parse(
            r#"{"streams":[{"codec_type":"audio"}],"format":{"format_name":"mxf","duration":"8"}}"#,
        );
        assert_eq!(p2_sound.kind, MediaKind::Audio);
    }

    #[test]
    fn guesses_from_names() {
        assert_eq!(kind_from_name(Path::new("a/b/theme.WAV")), MediaKind::Audio);
        assert_eq!(kind_from_name(Path::new("logo.png")), MediaKind::Image);
        assert_eq!(
            kind_from_name(Path::new("cam_a.mov")),
            MediaKind::AudioVideo
        );
        assert_eq!(
            kind_from_name(Path::new("XDROOT/Clip/C0001.MXF")),
            MediaKind::AudioVideo
        );
    }
}
