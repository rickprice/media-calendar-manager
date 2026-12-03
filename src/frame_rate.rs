//! Variable frame rate video made constant. Phones record at a frame rate that drifts with the
//! light and the load on the phone; Kdenlive edits at one fixed rate, so such clips slip out of
//! sync with their sound and stutter on the timeline. Uploads to a shoot are checked with
//! `ffprobe` and, when the rate varies, re-encoded at the nearest standard rate with `ffmpeg`
//! before they land on the NAS.
//!
//! A clip counts as variable when its average rate differs from its nominal rate
//! (`avg_frame_rate` against `r_frame_rate`), the same test Kdenlive and Shotcut use for their
//! warning. Constant clips, pictures and sound are left exactly as they came.

use std::path::Path;

use serde::Deserialize;
use tokio::process::Command;

/// A frame rate as a fraction, such as 30000/1001 for 29.97.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rate {
    pub num: u32,
    pub den: u32,
}

impl Rate {
    fn per_second(self) -> f64 {
        f64::from(self.num) / f64::from(self.den)
    }

    /// "30000/1001", as ffmpeg takes it.
    pub fn ffmpeg(self) -> String {
        format!("{}/{}", self.num, self.den)
    }
}

/// The rates cameras and editors use, slowest first.
const STANDARD: [Rate; 12] = [
    Rate {
        num: 24000,
        den: 1001,
    },
    Rate { num: 24, den: 1 },
    Rate { num: 25, den: 1 },
    Rate {
        num: 30000,
        den: 1001,
    },
    Rate { num: 30, den: 1 },
    Rate { num: 48, den: 1 },
    Rate { num: 50, den: 1 },
    Rate {
        num: 60000,
        den: 1001,
    },
    Rate { num: 60, den: 1 },
    Rate { num: 100, den: 1 },
    Rate {
        num: 120000,
        den: 1001,
    },
    Rate { num: 120, den: 1 },
];

/// How far the average may stray from the nominal rate (as a share of it) and still count as
/// constant: rounding in the container, not a drifting camera.
const SAME: f64 = 0.0001;

/// "30000/1001" or "25", as ffprobe prints a rate; None for "0/0" and anything unreadable.
fn parse(rate: &str) -> Option<Rate> {
    let (num, den) = rate.trim().split_once('/').unwrap_or((rate.trim(), "1"));
    let rate = Rate {
        num: num.parse().ok()?,
        den: den.parse().ok()?,
    };
    (rate.num > 0 && rate.den > 0).then_some(rate)
}

/// The standard rate nearest to `fps`.
fn nearest(fps: f64) -> Rate {
    STANDARD
        .into_iter()
        .min_by(|a, b| {
            (a.per_second() - fps)
                .abs()
                .total_cmp(&(b.per_second() - fps).abs())
        })
        .unwrap_or(Rate { num: 30, den: 1 })
}

/// The constant rate to give a clip with these nominal and average rates, or None when it is
/// constant already (or has no real rate, like a picture). The nominal rate wins when it is a
/// standard one close to the average (a phone set to 30 that averaged 29.98 stays 30); else
/// the standard rate nearest the average.
pub fn target(nominal: &str, average: &str) -> Option<Rate> {
    let average = parse(average)?.per_second();
    let nominal = parse(nominal);
    if let Some(n) = nominal {
        if ((n.per_second() - average) / n.per_second()).abs() <= SAME {
            return None;
        }
        if let Some(standard) = STANDARD
            .into_iter()
            .find(|s| (s.per_second() - n.per_second()).abs() < 0.001)
        {
            if ((standard.per_second() - average) / standard.per_second()).abs() < 0.05 {
                return Some(standard);
            }
        }
    }
    Some(nearest(average))
}

#[derive(Deserialize)]
struct Probed {
    #[serde(default)]
    streams: Vec<Stream>,
}

#[derive(Deserialize)]
struct Stream {
    r_frame_rate: Option<String>,
    avg_frame_rate: Option<String>,
    #[serde(default)]
    disposition: Option<Disposition>,
}

#[derive(Deserialize)]
struct Disposition {
    #[serde(default)]
    attached_pic: u8,
}

/// The rate to convert the file at `path` to, or None when it needs nothing: no moving
/// picture, or a constant rate already. Err when `ffprobe` can't run or can't read the file.
pub async fn check(path: &Path) -> Result<Option<Rate>, String> {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "V",
            "-show_entries",
            "stream=r_frame_rate,avg_frame_rate:stream_disposition=attached_pic",
            "-of",
            "json",
        ])
        .arg(path)
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|e| format!("could not run ffprobe: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    let probed: Probed = serde_json::from_slice(&out.stdout)
        .map_err(|e| format!("unexpected ffprobe output: {e}"))?;
    Ok(probed
        .streams
        .iter()
        .find(|s| s.disposition.as_ref().is_none_or(|d| d.attached_pic == 0))
        .and_then(|s| {
            target(
                s.r_frame_rate.as_deref().unwrap_or_default(),
                s.avg_frame_rate.as_deref().unwrap_or_default(),
            )
        }))
}

/// Re-encodes `input` at the constant `rate` into a new MP4 at `output` (never over a file
/// that is there): H.264 at a high quality (CRF 18) and AAC sound, every sound track kept, the
/// camera's dates and other metadata copied across.
pub async fn make_constant(input: &Path, output: &Path, rate: Rate) -> Result<(), String> {
    if tokio::fs::try_exists(output).await.unwrap_or(true) {
        return Err(format!("{} is there already", output.display()));
    }
    let out = Command::new("ffmpeg")
        .args(["-nostdin", "-hide_banner", "-v", "error", "-n", "-i"])
        .arg(input)
        .args([
            "-map",
            "0:V:0",
            "-map",
            "0:a?",
            "-map_metadata",
            "0",
            "-fps_mode",
            "cfr",
            "-r",
            &rate.ffmpeg(),
            "-c:v",
            "libx264",
            "-preset",
            "medium",
            "-crf",
            "18",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-b:a",
            "256k",
            "-movflags",
            "+faststart",
            "-f",
            "mp4",
        ])
        .arg(output)
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|e| format!("could not run ffmpeg: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        let _ = tokio::fs::remove_file(output).await;
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(num: u32, den: u32) -> Option<Rate> {
        Some(Rate { num, den })
    }

    #[test]
    fn constant_clips_are_left_alone() {
        assert_eq!(target("30000/1001", "30000/1001"), None);
        assert_eq!(target("25/1", "25/1"), None);
        // A container that rounds its duration a little.
        assert_eq!(target("30000/1001", "2997/100"), None);
    }

    #[test]
    fn pictures_and_sound_have_no_rate() {
        assert_eq!(target("25/1", "0/0"), None);
        assert_eq!(target("0/0", "0/0"), None);
        assert_eq!(target("", ""), None);
    }

    #[test]
    fn phone_clips_keep_the_rate_they_were_set_to() {
        // An iPhone set to 30 that averaged a little under.
        assert_eq!(target("30/1", "1795230/59873"), r(30, 1));
        // An Android phone set to 60.
        assert_eq!(target("60/1", "5872/99"), r(60, 1));
        assert_eq!(target("30000/1001", "29/1"), r(30000, 1001));
    }

    #[test]
    fn odd_nominal_rates_fall_back_to_the_nearest_standard() {
        // Some phones report a timebase as the nominal rate.
        assert_eq!(target("90000/1", "2997/100"), r(30000, 1001));
        assert_eq!(target("120/1", "24/1"), r(24, 1));
        assert_eq!(target("1000/1", "50/1"), r(50, 1));
    }

    #[test]
    fn rates_read_like_ffprobe_prints_them() {
        assert_eq!(parse("24000/1001"), r(24000, 1001));
        assert_eq!(parse("25"), r(25, 1));
        assert_eq!(parse("0/0"), None);
        assert_eq!(parse("x"), None);
        assert_eq!(
            Rate {
                num: 30000,
                den: 1001
            }
            .ffmpeg(),
            "30000/1001"
        );
    }

    fn have(tool: &str) -> bool {
        std::process::Command::new(tool)
            .arg("-version")
            .output()
            .is_ok_and(|o| o.status.success())
    }

    /// Makes a clip whose frames come at uneven times, the way a phone's do, then checks it is
    /// found and made constant. Skipped when ffmpeg isn't installed.
    #[tokio::test]
    async fn a_variable_clip_is_made_constant() {
        if !have("ffmpeg") || !have("ffprobe") {
            eprintln!("skipped: needs ffmpeg and ffprobe");
            return;
        }
        let dir = std::env::temp_dir().join(format!("mcm-vfr-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let vfr = dir.join("phone.mp4");
        // Frames at 30 a second, but every third one held for twice as long.
        let made = std::process::Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc=size=160x120:rate=30:duration=3",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=3",
                "-vf",
                "setpts='N/30/TB + floor(N/3)/30/TB'",
                "-fps_mode",
                "vfr",
                "-c:v",
                "libx264",
                "-c:a",
                "aac",
                "-shortest",
            ])
            .arg(&vfr)
            .output()
            .unwrap();
        assert!(
            made.status.success(),
            "{}",
            String::from_utf8_lossy(&made.stderr)
        );
        let rate = check(&vfr).await.unwrap().expect("found to vary");
        let fixed = dir.join("fixed.mp4");
        make_constant(&vfr, &fixed, rate).await.unwrap();
        assert_eq!(check(&fixed).await.unwrap(), None, "constant after");
        // Never over a file that is there.
        assert!(make_constant(&vfr, &fixed, rate).await.is_err());
        assert!(fixed.is_file());
        // A still picture needs nothing.
        let still = dir.join("still.png");
        let made = std::process::Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc=size=16x16",
                "-frames:v",
                "1",
            ])
            .arg(&still)
            .output()
            .unwrap();
        assert!(made.status.success());
        assert_eq!(check(&still).await.unwrap(), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
