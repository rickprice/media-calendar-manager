//! Release rules typed in English: "every Monday at 10:00", "the 1st of every month at 9am",
//! "the first and third Wednesday of the month at 18:00", "every other Friday at 6pm". A rule is
//! read into the same parts an iCalendar RRULE has (a frequency, an interval, weekdays with an
//! optional place in the month, days of the month and a clock time), which is what the database
//! stores; [`Rule::describe`] says it back in English so people can check it was read right.
//!
//! Anything the reader can't place is refused with words saying what it understood, never
//! guessed at.

use std::fmt::Write as _;

/// How often the rule's period repeats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Frequency {
    Daily,
    Weekly,
    Monthly,
}

impl Frequency {
    /// The code stored in `cadence_frequencies`.
    pub fn code(self) -> &'static str {
        match self {
            Frequency::Daily => "daily",
            Frequency::Weekly => "weekly",
            Frequency::Monthly => "monthly",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Some(match code {
            "daily" => Frequency::Daily,
            "weekly" => Frequency::Weekly,
            "monthly" => Frequency::Monthly,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub frequency: Frequency,
    /// Every this many days, weeks or months (1 is every one).
    pub every: i32,
    /// Weekly or monthly: days of the week, ISO numbered (1 is Monday, 7 is Sunday).
    pub weekdays: Vec<i16>,
    /// Monthly by weekday: which of them in the month, 1 to 5, or -1 for the last. Every
    /// weekday takes every place: "the first and third Monday and Wednesday".
    pub places: Vec<i16>,
    /// Monthly: days of the month, 1 to 31, or -1 for the last. A month without the day skips it.
    pub month_days: Vec<i16>,
    /// The clock time, in minutes after midnight.
    pub minute_of_day: i32,
}

const DAY_NAMES: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

const EXAMPLES: &str = "Try something like \"every Monday at 10:00\", \"every other Friday at 6pm\", \"the 1st of every month at 9am\" or \"the first and third Wednesday of the month at 18:00\".";

fn weekday(word: &str) -> Option<i16> {
    let word = word.strip_suffix('s').unwrap_or(word);
    Some(match word {
        "monday" | "mon" => 1,
        "tuesday" | "tue" | "tues" => 2,
        "wednesday" | "wed" => 3,
        "thursday" | "thu" | "thur" | "thurs" => 4,
        "friday" | "fri" => 5,
        "saturday" | "sat" => 6,
        "sunday" | "sun" => 7,
        _ => return None,
    })
}

/// "first", "1st", "third", "15th", "last" (-1).
fn ordinal(word: &str) -> Option<i16> {
    let named = match word {
        "first" => Some(1),
        "second" => Some(2),
        "third" => Some(3),
        "fourth" => Some(4),
        "fifth" => Some(5),
        "last" => Some(-1),
        _ => None,
    };
    if named.is_some() {
        return named;
    }
    let digits = word
        .strip_suffix("st")
        .or_else(|| word.strip_suffix("nd"))
        .or_else(|| word.strip_suffix("rd"))
        .or_else(|| word.strip_suffix("th"))?;
    let n: i16 = digits.parse().ok()?;
    (1..=31).contains(&n).then_some(n)
}

/// A count after "every": "2", "two", "other".
fn count(word: &str) -> Option<i32> {
    Some(match word {
        "other" => 2,
        "two" => 2,
        "three" => 3,
        "four" => 4,
        "five" => 5,
        "six" => 6,
        n => n.parse().ok().filter(|n| (1..=366).contains(n))?,
    })
}

/// A clock time from one or two tokens: "10:00", "6:30pm", "6", "pm", "noon", "midnight".
/// Returns minutes after midnight and how many tokens it used.
fn clock(tokens: &[String]) -> Option<(i32, usize)> {
    let first = tokens.first()?.as_str();
    match first {
        "noon" | "midday" => return Some((12 * 60, 1)),
        "midnight" => return Some((0, 1)),
        _ => {}
    }
    let (body, mut suffix, mut used) = if let Some(b) = first.strip_suffix("am") {
        (b, Some("am"), 1)
    } else if let Some(b) = first.strip_suffix("pm") {
        (b, Some("pm"), 1)
    } else {
        (first, None, 1)
    };
    if suffix.is_none() {
        if let Some(next) = tokens.get(1).map(String::as_str) {
            if next == "am" || next == "pm" {
                suffix = Some(if next == "am" { "am" } else { "pm" });
                used = 2;
            }
        }
    }
    let (hour, minute) = match body.split_once(':') {
        Some((h, m)) if m.len() == 2 => (h.parse::<i32>().ok()?, m.parse::<i32>().ok()?),
        Some(_) => return None,
        // A bare number is a time only with am or pm ("every 2 weeks" is not 2 o'clock).
        None if suffix.is_some() => (body.parse::<i32>().ok()?, 0),
        None => return None,
    };
    if !(0..60).contains(&minute) {
        return None;
    }
    let hour = match suffix {
        Some(_) if !(1..=12).contains(&hour) => return None,
        Some("am") => hour % 12,
        Some(_) => hour % 12 + 12,
        None if (0..24).contains(&hour) => hour,
        None => return None,
    };
    Some((hour * 60 + minute, used))
}

fn tokens(text: &str) -> Vec<String> {
    text.to_lowercase()
        .replace([',', ';', '.'], " ")
        .replace('&', " and ")
        .split_whitespace()
        .map(str::to_string)
        .collect()
}

impl Rule {
    /// Reads a rule typed in English, or says why it can't.
    pub fn parse(text: &str) -> Result<Rule, String> {
        let words = tokens(text);
        if words.is_empty() {
            return Err(format!("Say when episodes come out. {EXAMPLES}"));
        }
        let mut minute_of_day = None;
        let mut every: Option<i32> = None;
        let mut frequency: Option<Frequency> = None;
        let mut weekdays: Vec<i16> = Vec::new();
        let mut places: Vec<i16> = Vec::new();
        let mut month_days: Vec<i16> = Vec::new();
        // Ordinals read but not yet placed: before a weekday they are places in the month,
        // otherwise days of the month ("the 1st and 15th").
        let mut pending: Vec<i16> = Vec::new();
        let mut i = 0;
        while i < words.len() {
            let w = words[i].as_str();
            if let Some((minutes, used)) = clock(&words[i..]) {
                if minute_of_day.replace(minutes).is_some() {
                    return Err(
                        "Give one time of day per cadence; add another cadence for a second time."
                            .into(),
                    );
                }
                i += used;
                continue;
            }
            if let Some(day) = weekday(w) {
                if !pending.is_empty() {
                    if !weekdays.is_empty() && !places.is_empty() {
                        return Err("Each weekday in a cadence takes the same places in the month. For \"the first Monday and the last Friday\", add two cadences.".into());
                    }
                    places.append(&mut pending);
                }
                weekdays.push(day);
                i += 1;
                continue;
            }
            match w {
                "weekday" | "weekdays" => weekdays.extend(1..=5),
                "weekend" | "weekends" => weekdays.extend(6..=7),
                "every" | "each" => {
                    if let Some(n) = words.get(i + 1).and_then(|n| count(n)) {
                        // "every 2 weeks", "every other Friday"; not "every 1st" (an ordinal).
                        every = Some(n);
                        i += 1;
                    }
                }
                "daily" => frequency = frequency.or(Some(Frequency::Daily)),
                "day" | "days" => {
                    // "the last day of the month" is a day of the month; "every 3 days" a period.
                    if !pending.is_empty() {
                        month_days.append(&mut pending);
                    } else if frequency.is_none() {
                        frequency = Some(Frequency::Daily);
                    }
                }
                "weekly" | "week" | "weeks" => frequency = Some(Frequency::Weekly),
                "biweekly" | "fortnightly" | "fortnight" => {
                    frequency = Some(Frequency::Weekly);
                    every = Some(2);
                }
                "monthly" | "month" | "months" => frequency = Some(Frequency::Monthly),
                "quarterly" => {
                    frequency = Some(Frequency::Monthly);
                    every = Some(3);
                }
                "on" | "the" | "of" | "and" | "at" | "in" | "a" | "an" | "from" | "starting" => {}
                _ => match ordinal(w) {
                    Some(n) => pending.push(n),
                    None => return Err(format!("I didn't understand \"{w}\". {EXAMPLES}")),
                },
            }
            i += 1;
        }
        // Ordinals left over are days of the month: "the 1st and 15th of every month".
        month_days.append(&mut pending);

        let Some(minute_of_day) = minute_of_day else {
            return Err(
                "Give the time of day, such as \"at 10:00\", \"at 6pm\" or \"at noon\".".into(),
            );
        };
        let frequency = match frequency {
            Some(f) => f,
            None if !places.is_empty() || !month_days.is_empty() => Frequency::Monthly,
            None if !weekdays.is_empty() => Frequency::Weekly,
            None => return Err(format!("Say how often. {EXAMPLES}")),
        };
        // "every Monday" read "Monday" as a weekday; a daily rule with weekdays is weekly.
        let frequency = if frequency == Frequency::Daily && !weekdays.is_empty() {
            Frequency::Weekly
        } else {
            frequency
        };
        let last_is_last = |v: &mut Vec<i16>| {
            v.sort_by_key(|d| if *d < 0 { 99 } else { *d });
            v.dedup();
        };
        weekdays.sort();
        weekdays.dedup();
        last_is_last(&mut places);
        last_is_last(&mut month_days);
        let rule = Rule {
            frequency,
            every: every.unwrap_or(1),
            weekdays,
            places,
            month_days,
            minute_of_day,
        };
        rule.check()?;
        Ok(rule)
    }

    /// The rules the database also enforces, in words.
    pub fn check(&self) -> Result<(), String> {
        if !(1..=366).contains(&self.every) {
            return Err("Repeat every 1 to 366 days, weeks or months.".into());
        }
        if !(0..24 * 60).contains(&self.minute_of_day) {
            return Err("Give a time of day from 00:00 to 23:59.".into());
        }
        if self
            .places
            .iter()
            .any(|&n| n != -1 && !(1..=5).contains(&n))
        {
            return Err("A weekday comes at most five times a month.".into());
        }
        match self.frequency {
            Frequency::Daily => {
                if !self.weekdays.is_empty()
                    || !self.places.is_empty()
                    || !self.month_days.is_empty()
                {
                    return Err(format!("A daily rule doesn't name days. {EXAMPLES}"));
                }
            }
            Frequency::Weekly => {
                if self.weekdays.is_empty() {
                    return Err("Say which days of the week, such as \"every Monday and Thursday at 10:00\".".into());
                }
                if !self.places.is_empty() || !self.month_days.is_empty() {
                    return Err("\"First\" or \"last\" only fit a monthly rule, such as \"the first Monday of every month\".".into());
                }
            }
            Frequency::Monthly => {
                let by_weekday = !self.weekdays.is_empty();
                let by_date = !self.month_days.is_empty();
                if by_weekday && by_date {
                    return Err("Use either weekdays (\"the first Monday\") or dates (\"the 1st\") in one cadence, not both; add a second cadence for the other.".into());
                }
                if !by_weekday && !by_date {
                    return Err(
                        "Say which days of the month, such as \"the 1st\" or \"the last Friday\"."
                            .into(),
                    );
                }
                if by_weekday && self.places.is_empty() {
                    return Err("Say which one in the month, such as \"the first Monday\" or \"the last Friday\".".into());
                }
            }
        }
        Ok(())
    }

    /// The rule in English, as the series page shows it.
    pub fn describe(&self) -> String {
        let time = format!(
            "{:02}:{:02}",
            self.minute_of_day / 60,
            self.minute_of_day % 60
        );
        let days: Vec<&str> = self
            .weekdays
            .iter()
            .map(|d| DAY_NAMES[(*d - 1) as usize])
            .collect();
        let mut out = String::new();
        match self.frequency {
            Frequency::Daily => match self.every {
                1 => out.push_str("Every day"),
                n => {
                    let _ = write!(out, "Every {n} days");
                }
            },
            Frequency::Weekly => {
                let _ = match self.every {
                    1 => write!(out, "Every {}", join(&days)),
                    2 => write!(out, "Every other week on {}", join(&days)),
                    n => write!(out, "Every {n} weeks on {}", join(&days)),
                };
            }
            Frequency::Monthly => {
                let which: String = if days.is_empty() {
                    let dates: Vec<String> = self
                        .month_days
                        .iter()
                        .map(|&d| {
                            if d == -1 {
                                "last day".to_string()
                            } else {
                                nth(d)
                            }
                        })
                        .collect();
                    join(&dates.iter().map(String::as_str).collect::<Vec<_>>())
                } else {
                    let places: Vec<&str> = self.places.iter().map(|&n| place(n)).collect();
                    format!("{} {}", join(&places), join(&days))
                };
                let months = match self.every {
                    1 => "every month".to_string(),
                    2 => "every other month".to_string(),
                    n => format!("every {n} months"),
                };
                let _ = write!(out, "The {which} of {months}");
            }
        }
        let _ = write!(out, " at {time}");
        out
    }
}

fn join(items: &[&str]) -> String {
    match items {
        [] => String::new(),
        [one] => one.to_string(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

fn place(n: i16) -> &'static str {
    match n {
        1 => "first",
        2 => "second",
        3 => "third",
        4 => "fourth",
        5 => "fifth",
        _ => "last",
    }
}

fn nth(d: i16) -> String {
    let suffix = match (d % 10, d % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{d}{suffix}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Rule {
        Rule::parse(text).unwrap_or_else(|e| panic!("{text}: {e}"))
    }

    fn says(text: &str) -> String {
        read(text).describe()
    }

    #[test]
    fn weekly_rules() {
        assert_eq!(says("every Monday at 10:00"), "Every Monday at 10:00");
        assert_eq!(
            says("Tuesdays and Thursdays at 10am"),
            "Every Tuesday and Thursday at 10:00"
        );
        assert_eq!(
            says("every other Friday at 6pm"),
            "Every other week on Friday at 18:00"
        );
        assert_eq!(
            says("every 3 weeks on Mon, Wed & Fri at 6:30 pm"),
            "Every 3 weeks on Monday, Wednesday and Friday at 18:30"
        );
        assert_eq!(
            says("every weekday at noon"),
            "Every Monday, Tuesday, Wednesday, Thursday and Friday at 12:00"
        );
        assert_eq!(
            says("fortnightly on Sunday at 9am"),
            "Every other week on Sunday at 09:00"
        );
        let rule = read("every monday at 10:00");
        assert_eq!(rule.frequency, Frequency::Weekly);
        assert_eq!(rule.weekdays, vec![1]);
        assert_eq!(rule.minute_of_day, 600);
    }

    #[test]
    fn monthly_rules() {
        assert_eq!(
            says("the 1st of every month at 9am"),
            "The 1st of every month at 09:00"
        );
        assert_eq!(
            says("on the 1st and 15th of each month at 08:30"),
            "The 1st and 15th of every month at 08:30"
        );
        assert_eq!(
            says("the first and third Wednesday of the month at 18:00"),
            "The first and third Wednesday of every month at 18:00"
        );
        assert_eq!(
            says("last Friday of every month at 17:00"),
            "The last Friday of every month at 17:00"
        );
        assert_eq!(
            says("the last day of the month at 23:00"),
            "The last day of every month at 23:00"
        );
        assert_eq!(
            says("every other month on the second Tuesday at 10:00"),
            "The second Tuesday of every other month at 10:00"
        );
        assert_eq!(
            says("quarterly on the 5th at 12:00"),
            "The 5th of every 3 months at 12:00"
        );
        assert_eq!(
            says("the first and last Monday and Friday of the month at 10:00"),
            "The first and last Monday and Friday of every month at 10:00"
        );
        let rule = read("the first and third wednesday of the month at 18:00");
        assert_eq!((rule.weekdays, rule.places), (vec![3], vec![1, 3]));
    }

    #[test]
    fn daily_rules() {
        assert_eq!(says("every day at 07:00"), "Every day at 07:00");
        assert_eq!(says("daily at midnight"), "Every day at 00:00");
        assert_eq!(says("every 2 days at 19:15"), "Every 2 days at 19:15");
    }

    #[test]
    fn what_it_refuses() {
        for (text, words) in [
            ("every Monday", "time of day"),
            ("whenever we feel like it at 10:00", "didn't understand"),
            ("every Monday at 25:00", "didn't understand"),
            (
                "the first Monday and the 15th of the month at 10:00",
                "not both",
            ),
            ("every Monday at 10:00 and 14:00", "one time of day"),
            ("every month at 10:00", "which days of the month"),
            (
                "the sixth Monday of the month at 10:00",
                "didn't understand",
            ),
            ("the 6th Monday of the month at 10:00", "at most five"),
            (
                "the first Monday and the last Friday at 10:00",
                "add two cadences",
            ),
            ("", "Say when"),
        ] {
            let err = Rule::parse(text).expect_err(text);
            assert!(err.contains(words), "{text}: {err}");
        }
    }
}
