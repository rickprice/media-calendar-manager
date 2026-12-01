//! Week and month grids: dated items laid out on a calendar, server-side.
//!
//! A grid is days in the viewer's time zone, Monday first. A week is the seven days around its
//! anchor date; a month is every whole week that touches the anchor's month, so the first and
//! last rows also show a few days of the months either side. Pages fetch the items between
//! [`Layout::span`]'s two dates (start of the first day to start of the day after the last, both
//! in the viewer's zone, so a day with a clock change is 23 or 25 hours long) and hand them to
//! [`Grid::build`] with each item's local date. `templates/grid.html` draws it.

use chrono::{Datelike, Duration, Months, NaiveDate};

/// How a page shows its dated rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    List,
    Week,
    Month,
}

impl Layout {
    pub const ALL: [Layout; 3] = [Layout::List, Layout::Week, Layout::Month];

    pub fn parse(code: &str) -> Option<Layout> {
        Layout::ALL.into_iter().find(|l| l.code() == code)
    }

    pub fn code(self) -> &'static str {
        match self {
            Layout::List => "list",
            Layout::Week => "week",
            Layout::Month => "month",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Layout::List => "List",
            Layout::Week => "Week",
            Layout::Month => "Month",
        }
    }

    /// The days a grid around `anchor` shows: (first day, the day after the last). A list has
    /// no span of its own; it gets the week's.
    pub fn span(self, anchor: NaiveDate) -> (NaiveDate, NaiveDate) {
        match self {
            Layout::List | Layout::Week => {
                let start = monday_of(anchor);
                (start, start + Duration::days(7))
            }
            Layout::Month => {
                let first = first_of_month(anchor);
                let last = first + Months::new(1) - Duration::days(1);
                (monday_of(first), monday_of(last) + Duration::days(7))
            }
        }
    }

    /// The anchors of the grids before and after the one around `anchor`.
    pub fn steps(self, anchor: NaiveDate) -> (NaiveDate, NaiveDate) {
        match self {
            Layout::List | Layout::Week => {
                let start = monday_of(anchor);
                (start - Duration::days(7), start + Duration::days(7))
            }
            Layout::Month => {
                let first = first_of_month(anchor);
                (first - Months::new(1), first + Months::new(1))
            }
        }
    }

    /// The grid's heading: "November 2026", or "Week of Mon 30 Nov 2026".
    pub fn title(self, anchor: NaiveDate) -> String {
        match self {
            Layout::Month => anchor.format("%B %Y").to_string(),
            _ => format!("Week of {}", monday_of(anchor).format("%a %-d %b %Y")),
        }
    }
}

fn monday_of(day: NaiveDate) -> NaiveDate {
    day - Duration::days(i64::from(day.weekday().num_days_from_monday()))
}

fn first_of_month(day: NaiveDate) -> NaiveDate {
    day.with_day(1).unwrap_or(day)
}

/// One thing on a day.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// The local clock time, `HH:MM`.
    pub time: String,
    pub text: String,
    pub link: Option<String>,
    /// Done: drawn struck through.
    pub done: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Day {
    pub date: NaiveDate,
    /// What the cell's heading says: the day of the month, with the month's name on the 1st.
    pub label: String,
    /// In the month a month grid is about (always true in a week).
    pub in_focus: bool,
    pub today: bool,
    pub items: Vec<Item>,
    /// Items not drawn in a month cell, and where to see them all.
    pub more: usize,
    pub more_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grid {
    pub title: String,
    /// Rows of seven days, Monday first.
    pub weeks: Vec<Vec<Day>>,
    /// Items that were left out because the page reached its limit.
    pub capped: bool,
    /// Each day's item count in all, when the page fetched only a month's first few per day.
    pub totals: std::collections::HashMap<NaiveDate, i64>,
}

pub const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

/// The most items a month cell draws; the rest are a "+N more" link to that day's week.
/// A busy month would otherwise send every item of six weeks to the phone.
pub const MONTH_ITEMS_PER_DAY: usize = 4;

impl Grid {
    /// Lays out `items` (each with its local date, in time order) on the grid around `anchor`.
    /// Items outside the grid's days are dropped.
    pub fn build(
        layout: Layout,
        anchor: NaiveDate,
        today: NaiveDate,
        items: impl IntoIterator<Item = (NaiveDate, Item)>,
    ) -> Grid {
        let (start, end) = layout.span(anchor);
        let month = (anchor.year(), anchor.month());
        let mut days: Vec<Day> = start
            .iter_days()
            .take_while(|d| *d < end)
            .map(|date| Day {
                date,
                label: if date.day() == 1 {
                    date.format("%-d %b").to_string()
                } else {
                    date.day().to_string()
                },
                in_focus: layout != Layout::Month || (date.year(), date.month()) == month,
                today: date == today,
                items: Vec::new(),
                more: 0,
                more_url: String::new(),
            })
            .collect();
        for (date, item) in items {
            if let Some(day) = usize::try_from((date - start).num_days())
                .ok()
                .and_then(|i| days.get_mut(i))
            {
                day.items.push(item);
            }
        }
        let mut weeks = Vec::with_capacity(days.len() / 7);
        while !days.is_empty() {
            let rest = days.split_off(days.len().min(7));
            weeks.push(days);
            days = rest;
        }
        Grid {
            title: layout.title(anchor),
            weeks,
            capped: false,
            totals: Default::default(),
        }
    }

    /// In a month, keeps the first [`MONTH_ITEMS_PER_DAY`] items of each day and links the
    /// rest to `week(day)`, the week that shows them all. `total(day)` is how many items the
    /// day has in all: the page may have fetched only the first few. A week keeps everything.
    pub fn limit_month(
        &mut self,
        layout: Layout,
        total: impl Fn(NaiveDate) -> i64,
        week: impl Fn(NaiveDate) -> String,
    ) {
        if layout != Layout::Month {
            return;
        }
        for day in self.weeks.iter_mut().flatten() {
            day.items.truncate(MONTH_ITEMS_PER_DAY);
            let all = usize::try_from(total(day.date)).unwrap_or(0);
            if all > day.items.len() {
                day.more = all - day.items.len();
                day.more_url = week(day.date);
            }
        }
    }

    pub fn weekdays(&self) -> &'static [&'static str; 7] {
        &WEEKDAYS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    fn item(text: &str) -> Item {
        Item {
            time: "09:00".into(),
            text: text.into(),
            link: None,
            done: false,
        }
    }

    #[test]
    fn a_week_runs_monday_to_sunday() {
        // 2026-12-03 is a Thursday.
        assert_eq!(
            Layout::Week.span(d("2026-12-03")),
            (d("2026-11-30"), d("2026-12-07"))
        );
        assert_eq!(
            Layout::Week.span(d("2026-11-30")),
            (d("2026-11-30"), d("2026-12-07"))
        );
        assert_eq!(
            Layout::Week.span(d("2026-12-06")),
            (d("2026-11-30"), d("2026-12-07"))
        );
        assert_eq!(
            Layout::Week.steps(d("2026-12-03")),
            (d("2026-11-23"), d("2026-12-07"))
        );
    }

    #[test]
    fn a_month_covers_its_whole_weeks() {
        // November 2026 starts on a Sunday and ends on a Monday: six rows.
        let (start, end) = Layout::Month.span(d("2026-11-15"));
        assert_eq!((start, end), (d("2026-10-26"), d("2026-12-07")));
        // February 2027 starts on a Monday and ends on a Sunday: exactly four rows.
        let (start, end) = Layout::Month.span(d("2027-02-10"));
        assert_eq!((start, end), (d("2027-02-01"), d("2027-03-01")));
        // Stepping from the 31st lands on the neighbouring months, never skips one.
        assert_eq!(
            Layout::Month.steps(d("2027-01-31")),
            (d("2026-12-01"), d("2027-02-01"))
        );
    }

    #[test]
    fn items_land_on_their_days() {
        let grid = Grid::build(
            Layout::Month,
            d("2026-11-15"),
            d("2026-11-30"),
            [
                (d("2026-10-25"), item("before the grid")),
                (d("2026-10-26"), item("first cell")),
                (d("2026-11-30"), item("today a")),
                (d("2026-11-30"), item("today b")),
                (d("2026-12-06"), item("last cell")),
                (d("2026-12-07"), item("after the grid")),
            ],
        );
        assert_eq!(grid.title, "November 2026");
        assert_eq!(grid.weeks.len(), 6);
        assert!(grid.weeks.iter().all(|w| w.len() == 7));
        let first = &grid.weeks[0][0];
        assert_eq!(first.date, d("2026-10-26"));
        assert!(!first.in_focus);
        assert_eq!(first.items, [item("first cell")]);
        let today = &grid.weeks[5][0];
        assert!(today.today && today.in_focus);
        assert_eq!(today.items, [item("today a"), item("today b")]);
        assert_eq!(grid.weeks[5][6].items, [item("last cell")]);
        assert_eq!(grid.weeks[0][6].label, "1 Nov");
        let count: usize = grid.weeks.iter().flatten().map(|d| d.items.len()).sum();
        assert_eq!(count, 4);
    }

    #[test]
    fn a_month_cell_draws_a_few_items_and_links_the_rest() {
        let items: Vec<_> = (0..7)
            .map(|i| (d("2026-11-30"), item(&i.to_string())))
            .collect();
        let mut month = Grid::build(
            Layout::Month,
            d("2026-11-15"),
            d("2026-11-30"),
            items.clone(),
        );
        month.limit_month(Layout::Month, |_| 7, |day| format!("/week?at={day}"));
        let day = &month.weeks[5][0];
        assert_eq!(day.items.len(), MONTH_ITEMS_PER_DAY);
        assert_eq!(day.items[0], item("0"));
        assert_eq!(day.more, 3);
        assert_eq!(day.more_url, "/week?at=2026-11-30");
        // Days the database counted but didn't send are counted too.
        let mut fetched = Grid::build(
            Layout::Month,
            d("2026-11-15"),
            d("2026-11-30"),
            [(d("2026-11-30"), item("a"))],
        );
        fetched.limit_month(
            Layout::Month,
            |day| if day == d("2026-11-30") { 9 } else { 0 },
            |_| "/w".into(),
        );
        assert_eq!(
            (fetched.weeks[5][0].items.len(), fetched.weeks[5][0].more),
            (1, 8)
        );
        assert_eq!(fetched.weeks[5][1].more, 0);

        let mut week = Grid::build(Layout::Week, d("2026-11-30"), d("2026-11-30"), items);
        week.limit_month(Layout::Week, |_| 7, |_| unreachable!());
        assert_eq!(week.weeks[0][0].items.len(), 7);
    }

    #[test]
    fn a_week_grid_is_one_row_all_in_focus() {
        let grid = Grid::build(Layout::Week, d("2026-12-03"), d("2026-01-01"), []);
        assert_eq!(grid.title, "Week of Mon 30 Nov 2026");
        assert_eq!(grid.weeks.len(), 1);
        assert!(grid.weeks[0].iter().all(|d| d.in_focus && !d.today));
        assert_eq!(grid.weeks[0][1].label, "1 Dec");
    }

    #[test]
    fn layouts_round_trip() {
        for l in Layout::ALL {
            assert_eq!(Layout::parse(l.code()), Some(l));
        }
        assert_eq!(Layout::parse("year"), None);
    }
}
