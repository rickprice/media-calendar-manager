//! The calendar: every date worked out from the videos' releases (finish, go-live and upload
//! times per channel, milestones and stage deadlines), day by day in the viewer's time zone.
//! It shows as a list (any number of days), a week or a month (see [`crate::crud::grid`]).
//! It is a view of videos, so it needs the Videos screen on each calendar it shows; milestone
//! dates also need the Milestones screen there.

use askama::Template;
use axum::{
    extract::{Query, State},
    response::Response,
    routing::get,
    Router,
};
use chrono::NaiveDate;
use serde::Deserialize;
use tower_sessions::Session;
use uuid::Uuid;

use super::viewable;
use crate::{
    access::{Calendars, Screen},
    auth::SignedIn,
    crud::grid::{self, Grid, Layout},
    csrf,
    error::{render, AppError},
    AppState,
};

pub const PATH: &str = "/calendar";
/// The longest stretch one page shows, in days.
const MAX_DAYS: i32 = 92;
const DEFAULT_DAYS: i32 = 28;

pub fn routes() -> Router<AppState> {
    Router::new().route(PATH, get(page))
}

#[derive(Debug, Deserialize)]
pub struct CalendarQuery {
    /// The first day, in the viewer's zone (YYYY-MM-DD); today when absent.
    from: Option<String>,
    days: Option<i32>,
    /// Only this calendar; every calendar the viewer may see when absent.
    calendar: Option<String>,
    /// `list` (the default), `week` or `month`.
    layout: Option<String>,
}

struct Entry {
    day: String,
    time: String,
    kind: &'static str,
    label: String,
    video_id: Uuid,
    video: String,
    calendar: String,
    done: String,
    /// The first entry of its day, which draws the day heading.
    first_of_day: bool,
}

struct LayoutOption {
    code: &'static str,
    label: &'static str,
    selected: bool,
}

struct CalendarOption {
    pkid: Uuid,
    name: String,
    selected: bool,
}

#[derive(Template)]
#[template(path = "planning/calendar.html")]
struct CalendarPage {
    csrf_token: String,
    from: String,
    days: i32,
    calendars: Vec<CalendarOption>,
    entries: Vec<Entry>,
    /// The week or month grid; None for the list.
    grid: Option<Grid>,
    layouts: Vec<LayoutOption>,
    zone: String,
    prev: String,
    today: String,
    next: String,
}

fn kind_label(kind: &str) -> &'static str {
    match kind {
        "finish" => "Finish",
        "go_live" => "Goes live",
        "upload" => "Upload by",
        "milestone" => "Milestone",
        "stage" => "Stage deadline",
        "appointment" => "Appointment",
        "shoot_need" => "Shoot need deadline",
        _ => "Other",
    }
}

/// The ids to bind for a set of calendars: (every one?, these).
fn binds(calendars: &Calendars) -> (bool, Vec<Uuid>) {
    match calendars {
        Calendars::All => (true, Vec::new()),
        Calendars::Only(ids) => (false, ids.clone()),
    }
}

async fn page(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    Query(query): Query<CalendarQuery>,
) -> Result<Response, AppError> {
    let access = &signed_in.access;
    let videos = viewable(access, Screen::Videos);
    if videos.is_empty() {
        return Err(AppError::Forbidden);
    }
    let (all_videos, video_ids) = binds(&videos);
    let (all_milestones, milestone_ids) = binds(&viewable(access, Screen::Milestones));
    let (all_appointments, appointment_ids) = binds(&viewable(access, Screen::Appointments));
    let (all_needs, need_ids) = binds(&viewable(access, Screen::ShootNeeds));
    let zone = signed_in.user.time_zone.clone();
    let layout = query
        .layout
        .as_deref()
        .and_then(Layout::parse)
        .unwrap_or(Layout::List);
    let list_days = query.days.unwrap_or(DEFAULT_DAYS).clamp(1, MAX_DAYS);
    let only = query
        .calendar
        .as_deref()
        .and_then(|c| Uuid::parse_str(c).ok());

    let mut conn = state.pool.acquire().await?;
    let today = sqlx::query_scalar!(r#"SELECT (now() AT TIME ZONE $1)::date AS "today!""#, zone)
        .fetch_one(&mut *conn)
        .await?;
    let anchor = query
        .from
        .as_deref()
        .and_then(|f| NaiveDate::parse_from_str(f, "%Y-%m-%d").ok())
        .unwrap_or(today);
    // A grid fetches its whole weeks; a list the days asked for.
    let (from, days) = match layout {
        Layout::List => (anchor, list_days),
        _ => {
            let (start, end) = layout.span(anchor);
            (
                start,
                i32::try_from((end - start).num_days()).unwrap_or(MAX_DAYS),
            )
        }
    };

    // A month cell draws a few items per day, so the database picks each day's first ones
    // and counts the rest, instead of sending every item of six weeks.
    let per_day: i64 = if layout == Layout::Month {
        grid::MONTH_ITEMS_PER_DAY as i64
    } else {
        i64::MAX
    };
    let rows = sqlx::query!(
        r#"SELECT kind AS "kind!", label AS "label!", video_id AS "video_id!",
                  working_title AS "working_title!", calendar AS "calendar!", date AS "date!",
                  to_char(local, 'YYYY-MM-DD Dy') AS "day!", to_char(local, 'HH24:MI') AS "time!",
                  coalesce(to_char(done_at AT TIME ZONE $1, 'YYYY-MM-DD HH24:MI'), '') AS "done!",
                  day_total AS "day_total!"
             FROM (SELECT e.kind, e.label, e.video_id, v.working_title, c.name AS calendar,
                          e.due_at, e.done_at, l.local, l.local::date AS date,
                          count(*) OVER day AS day_total,
                          row_number() OVER (day ORDER BY e.due_at, v.working_title, e.kind) AS day_rank
                     FROM calendar_entries e
                     JOIN videos v ON v.pkid = e.video_id
                     JOIN series s ON s.pkid = v.series_id AND s.archived_at IS NULL
                     JOIN calendars c ON c.pkid = e.calendar_id AND c.archived_at IS NULL
                    CROSS JOIN LATERAL (SELECT e.due_at AT TIME ZONE $1 AS local) l
                    WHERE e.due_at >= local_to_utc($2::date::timestamp, $1)
                      AND e.due_at <  local_to_utc(($2::date + $3::int)::timestamp, $1)
                      AND ($4 OR e.calendar_id = ANY($5))
                      AND (e.kind <> 'milestone' OR $6 OR e.calendar_id = ANY($7))
                      AND ($8::uuid IS NULL OR e.calendar_id = $8)
                      AND (e.kind <> 'appointment' OR $9 OR e.calendar_id = ANY($10))
                      AND (e.kind <> 'shoot_need' OR $11 OR e.calendar_id = ANY($12))
                   WINDOW day AS (PARTITION BY l.local::date)) x
            WHERE day_rank <= $13
            ORDER BY due_at, working_title, kind
            LIMIT 2000"#,
        zone,
        from,
        days,
        all_videos,
        &video_ids,
        all_milestones,
        &milestone_ids,
        only,
        all_appointments,
        &appointment_ids,
        all_needs,
        &need_ids,
        per_day,
    )
    .fetch_all(&mut *conn)
    .await?;

    let mut entries: Vec<Entry> = Vec::with_capacity(rows.len());
    let mut items: Vec<(NaiveDate, grid::Item)> = Vec::new();
    let mut day_totals: std::collections::HashMap<NaiveDate, i64> = Default::default();
    for r in rows {
        day_totals.insert(r.date, r.day_total);
        if layout != Layout::List {
            let text = [
                kind_label(&r.kind),
                r.label.as_str(),
                r.working_title.as_str(),
            ]
            .into_iter()
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
            items.push((
                r.date,
                grid::Item {
                    time: r.time,
                    text,
                    link: Some(format!("/videos/{}", r.video_id)),
                    done: !r.done.is_empty(),
                },
            ));
            continue;
        }
        let first_of_day = entries.last().is_none_or(|e| e.day != r.day);
        entries.push(Entry {
            first_of_day,
            day: r.day,
            time: r.time,
            kind: kind_label(&r.kind),
            label: r.label,
            video_id: r.video_id,
            video: r.working_title,
            calendar: r.calendar,
            done: r.done,
        });
    }

    let calendars = sqlx::query!(
        "SELECT pkid, name FROM calendars WHERE archived_at IS NULL ORDER BY lower(name)"
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .filter(|c| videos.contains(c.pkid))
    .map(|c| CalendarOption {
        selected: Some(c.pkid) == only,
        pkid: c.pkid,
        name: c.name,
    })
    .collect();

    let calendar = only.map(|c| c.to_string()).unwrap_or_default();
    let link = |layout: Layout, start: NaiveDate| {
        let mut url = format!("{PATH}?from={}", start.format("%Y-%m-%d"));
        if layout == Layout::List {
            url.push_str(&format!("&days={list_days}"));
        } else {
            url.push_str(&format!("&layout={}", layout.code()));
        }
        if !calendar.is_empty() {
            url.push_str(&format!("&calendar={calendar}"));
        }
        url
    };
    let (prev, next) = match layout {
        Layout::List => {
            let step = chrono::Duration::days(i64::from(list_days));
            (from - step, from + step)
        }
        _ => layout.steps(anchor),
    };
    render(CalendarPage {
        csrf_token: csrf::token(&session).await?,
        from: anchor.format("%Y-%m-%d").to_string(),
        prev: link(layout, prev),
        today: link(layout, today),
        next: link(layout, next),
        days: list_days,
        calendars,
        entries,
        grid: (layout != Layout::List).then(|| {
            let mut grid = Grid::build(layout, anchor, today, items);
            grid.limit_month(
                layout,
                |day| day_totals.get(&day).copied().unwrap_or(0),
                |day| link(Layout::Week, day),
            );
            grid
        }),
        layouts: Layout::ALL
            .into_iter()
            .map(|l| LayoutOption {
                code: l.code(),
                label: l.label(),
                selected: l == layout,
            })
            .collect(),
        zone,
    })
}
