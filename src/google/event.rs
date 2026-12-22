//! What a calendar entry looks like as a Google event, and reading one back: the title with its
//! video, the notes above a footer the app keeps, and times as instants in UTC (Google shows
//! them in each viewer's own zone, so there is no clock-time arithmetic here).

use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// The line that starts the footer. Everything above it is the appointment's notes.
const FOOTER: &str = "---- Media calendar ----";
/// Google keeps at most 8,192 characters of description. Longer notes are cut to this, and are
/// then never read back, so the app's full notes are safe.
const MAX_NOTES: usize = 7000;
const MAX_NAME: usize = 200;

/// The parts of an event the sync cares about, as the app wants them or as Google has them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Body {
    pub summary: String,
    pub starts_at: DateTime<Utc>,
    pub ends_at: DateTime<Utc>,
    pub location: String,
    pub description: String,
    /// Whether it blocks the time for whoever has the calendar (a shoot does, a deadline not).
    #[serde(default)]
    pub busy: bool,
}

impl Body {
    /// As the API takes it. A `patch` also clears what the app never sets: an all-day date and
    /// a repeat.
    pub fn to_json(&self, patch: bool) -> Value {
        let at = |time| {
            let mut value = json!({ "dateTime": rfc3339(time) });
            if patch {
                value["date"] = Value::Null;
            }
            value
        };
        let mut body = json!({
            "status": "confirmed",
            "summary": self.summary,
            "location": self.location,
            "description": self.description,
            "start": at(self.starts_at),
            "end": at(self.ends_at),
            "transparency": if self.busy { "opaque" } else { "transparent" },
        });
        if patch {
            body["recurrence"] = Value::Null;
        }
        body
    }
}

pub fn rfc3339(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// An event as Google sends it. A deleted one may have nothing but its id.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    pub id: String,
    #[serde(default)]
    pub etag: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub location: String,
    #[serde(default)]
    pub description: String,
    pub start: Option<When>,
    pub end: Option<When>,
    pub recurrence: Option<Vec<String>>,
    pub recurring_event_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct When {
    pub date_time: Option<DateTime<Utc>>,
    /// An all-day event's day.
    pub date: Option<NaiveDate>,
}

impl Event {
    /// An event Google no longer has at all.
    pub fn gone(id: &str) -> Self {
        Self {
            id: id.to_string(),
            etag: String::new(),
            status: "cancelled".into(),
            summary: String::new(),
            location: String::new(),
            description: String::new(),
            start: None,
            end: None,
            recurrence: None,
            recurring_event_id: None,
        }
    }

    pub fn deleted(&self) -> bool {
        self.status == "cancelled"
    }

    /// One of a repeating event's, or the event that repeats.
    pub fn repeats(&self) -> bool {
        self.recurring_event_id.is_some() || self.recurrence.as_ref().is_some_and(|r| !r.is_empty())
    }

    /// The parts the sync cares about, given its start and end as instants.
    pub fn body(&self, starts_at: DateTime<Utc>, ends_at: DateTime<Utc>) -> Body {
        Body {
            summary: self.summary.clone(),
            starts_at,
            ends_at,
            location: self.location.clone(),
            description: self.description.clone(),
            busy: false,
        }
    }
}

/// What the title and footer say about the video an entry belongs to.
pub struct Video<'a> {
    pub title: &'a str,
    pub series: &'a str,
    pub episode: Option<i32>,
}

/// An entry the app counts back or forward to: a quarter of an hour on the calendar that
/// doesn't block anyone's time.
pub fn deadline(kind: &str, label: &str, due_at: DateTime<Utc>, done: bool, video: &Video) -> Body {
    let title = video.title;
    let what = match kind {
        "finish" => format!("Finish: {title}"),
        "go_live" => format!("Goes live: {title} on {label}"),
        "upload" => format!("Upload by: {title} to {label}"),
        "stage" => format!("Stage due: {label} ({title})"),
        "shoot_need" => format!("Shoot need: {label} ({title})"),
        _ => format!("{label} ({title})"),
    };
    Body {
        summary: if done { format!("✓ {what}") } else { what },
        starts_at: due_at,
        ends_at: due_at + chrono::Duration::minutes(15),
        location: String::new(),
        description: footer(
            video,
            "Worked out by the media calendar. Changes made here are put back.",
        ),
        busy: false,
    }
}

pub fn shoot(
    name: &str,
    starts_at: DateTime<Utc>,
    ends_at: DateTime<Utc>,
    location: &str,
    notes: &str,
    video: &Video,
    takes_changes: bool,
) -> Body {
    let notes = notes.trim();
    let footer = footer(
        video,
        if takes_changes {
            "Kept in step with the media calendar. Write notes above the line."
        } else {
            "Kept by the media calendar. Changes made here are put back."
        },
    );
    let description = if notes.is_empty() {
        footer
    } else if notes_too_long(notes) {
        let start: String = notes.chars().take(MAX_NOTES).collect();
        format!(
            "{start}…\n(The rest is in the media calendar. Change these notes there.)\n\n{footer}"
        )
    } else {
        format!("{notes}\n\n{footer}")
    };
    Body {
        summary: format!("{name}{}", suffix(video.title)),
        starts_at,
        ends_at,
        location: location.to_string(),
        description,
        busy: true,
    }
}

/// Whether notes are cut on the way to Google, and so never read back.
pub fn notes_too_long(notes: &str) -> bool {
    notes.trim().chars().count() > MAX_NOTES
}

fn footer(video: &Video, about: &str) -> String {
    let episode = video
        .episode
        .map(|n| format!(", episode {n}"))
        .unwrap_or_default();
    format!(
        "{FOOTER}\nVideo: {}\nSeries: {}{episode}\n{about}",
        video.title, video.series
    )
}

fn suffix(video: &str) -> String {
    format!(" ({video})")
}

/// The appointment's name in an event's title: without the video the app added, if that is
/// still there. None when nothing is left.
pub fn name_in(summary: &str, video: &str) -> Option<String> {
    let summary = summary.trim();
    let name = summary
        .strip_suffix(suffix(video).trim_start())
        .unwrap_or(summary)
        .trim();
    (!name.is_empty()).then(|| name.chars().take(MAX_NAME).collect())
}

/// The notes in an event's description, as Markdown: what is above the footer, or everything
/// when someone removed it.
pub fn notes_in(description: &str) -> String {
    let text = markdown(description);
    let notes = match text.find(FOOTER) {
        Some(at) => &text[..at],
        None => &text,
    };
    notes.trim().to_string()
}

/// A new event the app should offer as an appointment says so at the start of its title.
pub fn is_new_shoot(summary: &str) -> bool {
    let start = summary.trim_start().to_lowercase();
    ["shoot:", "appointment:"]
        .iter()
        .any(|word| start.starts_with(word))
}

/// How well an event's title names a video: its title, its series and its episode number each
/// count. Zero when nothing matches.
pub fn names_video(summary: &str, video: &Video) -> u32 {
    let words = words(summary);
    let has = |name: &str| {
        let name = self::words(name);
        !name.is_empty() && words.windows(name.len()).any(|w| w == name)
    };
    let episode = video.episode.is_some_and(|n| {
        words.iter().any(|word| {
            word.strip_prefix('e')
                .and_then(|digits| digits.parse().ok())
                == Some(n)
        })
    });
    4 * u32::from(has(video.title)) + 2 * u32::from(has(video.series)) + 2 * u32::from(episode)
}

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// Google's web page saves a description as simple HTML once someone edits it there. This turns
/// that back into Markdown: line breaks, lists, bold, italics and links; other known tags are
/// dropped, and anything that isn't a tag (`a < b`) stays as it is.
fn markdown(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut link: Option<(String, usize)> = None;
    let mut rest = html;
    while let Some(at) = rest.find('<') {
        out.push_str(&unescape(&rest[..at]));
        rest = &rest[at..];
        let Some((tag, after)) = rest[1..].split_once('>') else {
            break;
        };
        let name: String = tag
            .trim_start_matches('/')
            .chars()
            .take_while(char::is_ascii_alphanumeric)
            .collect::<String>()
            .to_ascii_lowercase();
        let closing = tag.starts_with('/');
        match (name.as_str(), closing) {
            ("br", _) => out.push('\n'),
            ("p" | "div" | "ul" | "ol", _) => {
                if !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
            }
            ("li", false) => {
                if !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
                out.push_str("- ");
            }
            ("li", true) => out.push('\n'),
            ("b" | "strong", _) => out.push_str("**"),
            ("i" | "em", _) => out.push('*'),
            ("a", false) => {
                let href = tag
                    .split_once("href=\"")
                    .and_then(|(_, v)| v.split_once('"'))
                    .map(|(v, _)| unescape(v))
                    .unwrap_or_default();
                link = Some((href, out.len()));
            }
            ("a", true) => {
                if let Some((href, start)) = link.take() {
                    let text = out.split_off(start);
                    if href.is_empty() || href == text {
                        out.push_str(&text);
                    } else {
                        out.push_str(&format!("[{text}]({href})"));
                    }
                }
            }
            ("span" | "u" | "html" | "body" | "font" | "s", _) => {}
            _ => {
                // Not a tag we know: text the person wrote.
                out.push('<');
                rest = &rest[1..];
                continue;
            }
        }
        rest = after;
    }
    out.push_str(&unescape(rest));
    out
}

fn unescape(text: &str) -> String {
    text.replace("&nbsp;", " ")
        .replace('\u{a0}', " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOPE: Video = Video {
        title: "Hope",
        series: "Sunday service",
        episode: Some(14),
    };

    fn at(text: &str) -> DateTime<Utc> {
        text.parse().unwrap()
    }

    fn shoot_with(notes: &str) -> Body {
        shoot(
            "Interview",
            at("2027-03-14T14:00:00Z"),
            at("2027-03-14T16:00:00Z"),
            "Studio B",
            notes,
            &HOPE,
            true,
        )
    }

    #[test]
    fn a_shoots_name_and_notes_come_back_as_they_went() {
        let body = shoot_with("Call time 9:00\n\n- [ ] keys");
        assert_eq!(body.summary, "Interview (Hope)");
        assert_eq!(name_in(&body.summary, "Hope").unwrap(), "Interview");
        assert_eq!(notes_in(&body.description), "Call time 9:00\n\n- [ ] keys");
        assert_eq!(notes_in(&shoot_with("").description), "");
    }

    #[test]
    fn a_retitled_event_is_read_with_or_without_the_video() {
        assert_eq!(name_in("Re-shoot (Hope)", "Hope").unwrap(), "Re-shoot");
        assert_eq!(name_in("Re-shoot", "Hope").unwrap(), "Re-shoot");
        assert_eq!(name_in(" (Hope)", "Hope"), None);
        assert_eq!(name_in("  ", "Hope"), None);
    }

    #[test]
    fn notes_edited_on_googles_web_page_come_back_as_markdown() {
        let html = "Bring <b>two</b> lights &amp; stands<br>\
                    <ul><li>keys</li><li><a href=\"https://example.org/map\">map</a></li></ul>\
                    ---- Media calendar ----<br>Video: Hope";
        assert_eq!(
            notes_in(html),
            "Bring **two** lights & stands\n- keys\n- [map](https://example.org/map)"
        );
        assert_eq!(notes_in("a < b, <3 and 5 > 4"), "a < b, <3 and 5 > 4");
    }

    #[test]
    fn long_notes_fit_google() {
        let notes = "é".repeat(20_000);
        assert!(notes_too_long(&notes));
        assert!(shoot_with(&notes).description.chars().count() < 8192);
        assert!(!notes_too_long("short"));
    }

    #[test]
    fn only_titles_that_say_so_are_new_shoots() {
        assert!(is_new_shoot("Shoot: Hope, E014"));
        assert!(is_new_shoot(" appointment: dentist scene"));
        assert!(!is_new_shoot("Dentist"));
        assert!(!is_new_shoot("Photo shoot: family"));
    }

    #[test]
    fn a_title_names_its_video_by_title_series_or_episode() {
        assert_eq!(names_video("Shoot: Hope, E014", &HOPE), 6);
        assert_eq!(names_video("Shoot: Sunday Service E14", &HOPE), 4);
        assert_eq!(names_video("Shoot: hopeful people", &HOPE), 0);
        assert_eq!(names_video("Shoot: E15", &HOPE), 0);
    }

    #[test]
    fn times_go_out_as_instants_and_a_patch_clears_an_all_day_date() {
        let body = shoot_with("").to_json(true);
        assert_eq!(body["start"]["dateTime"], "2027-03-14T14:00:00Z");
        assert!(body["start"]["date"].is_null());
        assert!(shoot_with("").to_json(false).get("recurrence").is_none());
    }

    #[test]
    fn events_are_read_whatever_offset_google_uses() {
        let event: Event = serde_json::from_str(
            r#"{"id":"x","start":{"dateTime":"2027-03-14T10:00:00-04:00"},"end":{"date":"2027-03-15"}}"#,
        )
        .unwrap();
        assert_eq!(
            event.start.unwrap().date_time.unwrap(),
            at("2027-03-14T14:00:00Z")
        );
        assert!(event.end.unwrap().date.is_some());
    }
}
