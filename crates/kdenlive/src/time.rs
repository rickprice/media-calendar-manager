//! Frame rates, video profiles and the lengths people type ("1:30", "4:00", "90", "120f").

use serde::de::{self, Deserializer, Visitor};
use serde::Deserialize;
use std::fmt;

/// Frames per second as a fraction, so 23.976 is exactly 24000/1001.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fps {
    pub num: u32,
    pub den: u32,
}

impl Fps {
    /// Whole frames nearest to `seconds`.
    pub fn frames(self, seconds: f64) -> u64 {
        (seconds * f64::from(self.num) / f64::from(self.den))
            .round()
            .max(0.0) as u64
    }

    /// Kdenlive's display timecode, HH:MM:SS:FF (";" before the frames for NTSC rates).
    pub fn timecode(self, frames: u64) -> String {
        let per_second = u64::from((self.num + self.den / 2) / self.den).max(1);
        let ff = frames % per_second;
        let total_seconds = frames / per_second;
        let sep = if self.den == 1001 { ';' } else { ':' };
        format!(
            "{:02}:{:02}:{:02}{sep}{:02}",
            total_seconds / 3600,
            total_seconds / 60 % 60,
            total_seconds % 60,
            ff
        )
    }
}

/// A Kdenlive / MLT video profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    /// Kdenlive's profile name, such as `atsc_1080p_2398`.
    pub name: String,
    pub description: String,
    pub width: u32,
    pub height: u32,
    pub fps: Fps,
    pub colorspace: u32,
}

const SIZES: [(&str, &str, u32, u32); 3] = [
    ("atsc_720p", "HD 720p", 1280, 720),
    ("atsc_1080p", "HD 1080p", 1920, 1080),
    ("uhd_2160p", "UHD 2160p", 3840, 2160),
];

const RATES: [(&str, &str, u32, u32); 8] = [
    ("2398", "23.98", 24000, 1001),
    ("24", "24", 24, 1),
    ("25", "25", 25, 1),
    ("2997", "29.97", 30000, 1001),
    ("30", "30", 30, 1),
    ("50", "50", 50, 1),
    ("5994", "59.94", 60000, 1001),
    ("60", "60", 60, 1),
];

impl Profile {
    /// Looks up one of the stock progressive profiles: `atsc_720p_*`, `atsc_1080p_*` or
    /// `uhd_2160p_*`, with a rate of 2398, 24, 25, 2997, 30, 50, 5994 or 60, or the vertical
    /// `vertical_hd_30` / `vertical_hd_60`.
    pub fn named(name: &str) -> Option<Profile> {
        // MLT's vertical (9:16) profiles, for Shorts. MLT has only these two rates.
        for (suffix, num) in [("30", 30), ("60", 60)] {
            if name == format!("vertical_hd_{suffix}") {
                return Some(Profile {
                    name: name.to_string(),
                    description: format!("Vertical HD {suffix} fps"),
                    width: 1080,
                    height: 1920,
                    fps: Fps { num, den: 1 },
                    colorspace: 709,
                });
            }
        }
        for (prefix, label, width, height) in SIZES {
            for (suffix, rate, num, den) in RATES {
                if name == format!("{prefix}_{suffix}") {
                    return Some(Profile {
                        name: name.to_string(),
                        description: format!("{label} {rate} fps"),
                        width,
                        height,
                        fps: Fps { num, den },
                        colorspace: 709,
                    });
                }
            }
        }
        None
    }

    /// Every profile name [`Profile::named`] accepts.
    pub fn names() -> Vec<String> {
        SIZES
            .iter()
            .flat_map(|(p, ..)| RATES.iter().map(move |(s, ..)| format!("{p}_{s}")))
            .chain(["vertical_hd_30".to_string(), "vertical_hd_60".to_string()])
            .collect()
    }
}

/// A length or offset as typed in the YAML: seconds (`90`, `"1:30"`, `"1:02:03.5"`) or an
/// exact frame count (`"120f"`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Length {
    Seconds(f64),
    Frames(u64),
}

impl Length {
    pub fn frames(self, fps: Fps) -> u64 {
        match self {
            Length::Seconds(s) => fps.frames(s),
            Length::Frames(f) => f,
        }
    }

    /// Parses "90", "1:30", "1:02:03.5" or "120f".
    pub fn parse(text: &str) -> Result<Length, String> {
        let t = text.trim();
        let bad = || {
            format!("\"{text}\" is not a length; use seconds (90), m:ss (1:30), h:mm:ss or frames (120f)")
        };
        if let Some(f) = t.strip_suffix('f') {
            return f
                .trim()
                .parse::<u64>()
                .map(Length::Frames)
                .map_err(|_| bad());
        }
        let parts: Vec<&str> = t.split(':').collect();
        if parts.is_empty() || parts.len() > 3 {
            return Err(bad());
        }
        let mut seconds = 0.0;
        for (i, part) in parts.iter().enumerate() {
            let last = i == parts.len() - 1;
            let value: f64 = if last {
                part.parse().map_err(|_| bad())?
            } else {
                part.parse::<u64>().map_err(|_| bad())? as f64
            };
            if !value.is_finite() || value < 0.0 || (i > 0 && value >= 60.0) {
                return Err(bad());
            }
            seconds = seconds * 60.0 + value;
        }
        Ok(Length::Seconds(seconds))
    }
}

impl<'de> Deserialize<'de> for Length {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl Visitor<'_> for V {
            type Value = Length;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a length such as 90, \"1:30\" or \"120f\"")
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Length, E> {
                Ok(Length::Seconds(v as f64))
            }
            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Length, E> {
                u64::try_from(v)
                    .map(|v| Length::Seconds(v as f64))
                    .map_err(|_| E::custom("a length can't be negative"))
            }
            fn visit_f64<E: de::Error>(self, v: f64) -> Result<Length, E> {
                if v.is_finite() && v >= 0.0 {
                    Ok(Length::Seconds(v))
                } else {
                    Err(E::custom("a length can't be negative"))
                }
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Length, E> {
                Length::parse(v).map_err(E::custom)
            }
        }
        d.deserialize_any(V)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NTSC_FILM: Fps = Fps {
        num: 24000,
        den: 1001,
    };

    #[test]
    fn parses_lengths() {
        assert_eq!(Length::parse("90"), Ok(Length::Seconds(90.0)));
        assert_eq!(Length::parse("1:30"), Ok(Length::Seconds(90.0)));
        assert_eq!(Length::parse("1:02:03.5"), Ok(Length::Seconds(3723.5)));
        assert_eq!(Length::parse("120f"), Ok(Length::Frames(120)));
        assert!(Length::parse("1:75").is_err());
        assert!(Length::parse("abc").is_err());
        assert!(Length::parse("-3").is_err());
        assert!(Length::parse("1:2:3:4").is_err());
    }

    #[test]
    fn counts_frames_at_ntsc_rates() {
        assert_eq!(NTSC_FILM.frames(1.0), 24);
        assert_eq!(NTSC_FILM.frames(60.0), 1439);
        assert_eq!(Length::Seconds(1200.0).frames(NTSC_FILM), 28771);
        assert_eq!(Length::Frames(7).frames(NTSC_FILM), 7);
    }

    #[test]
    fn writes_timecodes() {
        assert_eq!(NTSC_FILM.timecode(1), "00:00:00;01");
        assert_eq!(
            Fps { num: 25, den: 1 }.timecode(25 * 3661 + 3),
            "01:01:01:03"
        );
    }

    #[test]
    fn knows_the_stock_profiles() {
        let p = Profile::named("atsc_1080p_2398").unwrap();
        assert_eq!((p.width, p.height, p.fps), (1920, 1080, NTSC_FILM));
        assert_eq!(p.description, "HD 1080p 23.98 fps");
        assert!(Profile::named("uhd_2160p_5994").is_some());
        assert!(Profile::named("dv_ntsc").is_none());
        let v = Profile::named("vertical_hd_30").unwrap();
        assert_eq!(
            (v.width, v.height, v.fps),
            (1080, 1920, Fps { num: 30, den: 1 })
        );
        assert_eq!(Profile::names().len(), 26);
    }
}
