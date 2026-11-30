//! My appointments: the signed-in person's own bookings from today on, and, for a crew lead,
//! every booking of the people on the crews they lead right now. People are booked as users so
//! that each can see where they need to be; this page needs no screen, because it only shows a
//! person their own bookings (and a lead their crew's). The appointment itself opens only for
//! someone with the Appointments screen on its calendar.

use askama::Template;
use axum::{extract::State, response::Response, routing::get, Router};
use tower_sessions::Session;
use uuid::Uuid;

use crate::{
    access::Screen,
    admin::SHOW_TIME,
    auth::SignedIn,
    csrf,
    error::{render, AppError},
    planning::viewable,
    AppState,
};

pub const PATH: &str = "/my-appointments";

pub fn routes() -> Router<AppState> {
    Router::new().route(PATH, get(page))
}

/// One booking on the page.
struct Row {
    /// Set when the person may open the appointment.
    link: Option<Uuid>,
    who: String,
    name: String,
    starts: String,
    ends: String,
    location: String,
    video: String,
}

#[derive(Template)]
#[template(path = "shoots/mine.html")]
struct MinePage {
    csrf_token: String,
    zone: String,
    mine: Vec<Row>,
    /// None when the person leads no crew right now.
    crews: Option<Vec<Row>>,
}

async fn page(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
) -> Result<Response, AppError> {
    let zone = signed_in.user.time_zone.clone();
    let user = signed_in.user.pkid;
    let opens = viewable(&signed_in.access, Screen::Appointments);
    let mut conn = state.pool.acquire().await?;
    let today = sqlx::query_scalar!(
        r#"SELECT local_to_utc((now() AT TIME ZONE $1)::date::timestamp, $1) AS "today!""#,
        zone
    )
    .fetch_one(&mut *conn)
    .await?;
    let mine = sqlx::query!(
        r#"SELECT a.pkid, a.calendar_id, a.name, coalesce(a.location, '') AS "location!",
                  to_char(a.starts_at AT TIME ZONE $3, $4) AS "starts!",
                  to_char(a.ends_at AT TIME ZONE $3, $4) AS "ends!", v.working_title
             FROM appointment_people ap
             JOIN appointments a ON a.pkid = ap.appointment_id AND a.archived_at IS NULL
             JOIN videos v       ON v.pkid = a.video_id AND v.archived_at IS NULL
             JOIN calendars c    ON c.pkid = a.calendar_id AND c.archived_at IS NULL
            WHERE ap.user_id = $1 AND ap.archived_at IS NULL AND a.ends_at >= $2
            ORDER BY a.starts_at
            LIMIT 500"#,
        user,
        today,
        zone,
        SHOW_TIME
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|r| Row {
        link: opens.contains(r.calendar_id).then_some(r.pkid),
        who: String::new(),
        name: r.name,
        starts: r.starts,
        ends: r.ends,
        location: r.location,
        video: r.working_title,
    })
    .collect();
    let leads = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM crew_members m JOIN crews cr ON cr.pkid = m.crew_id
                           WHERE m.user_id = $1 AND m.is_lead AND cr.archived_at IS NULL
                             AND tstzrange(m.starts_at, m.ends_at, '[)') @> now()) AS "leads!""#,
        user
    )
    .fetch_one(&mut *conn)
    .await?;
    let crews = if leads {
        Some(
            sqlx::query!(
                r#"SELECT DISTINCT u.display_name, a.pkid, a.calendar_id, a.name,
                          coalesce(a.location, '') AS "location!", a.starts_at,
                          to_char(a.starts_at AT TIME ZONE $3, $4) AS "starts!",
                          to_char(a.ends_at AT TIME ZONE $3, $4) AS "ends!", v.working_title
                     FROM crew_members lead
                     JOIN crews cr              ON cr.pkid = lead.crew_id AND cr.archived_at IS NULL
                     JOIN crew_members cm       ON cm.crew_id = lead.crew_id
                                               AND tstzrange(cm.starts_at, cm.ends_at, '[)') @> now()
                     JOIN users u               ON u.pkid = cm.user_id
                     JOIN appointment_people ap ON ap.user_id = cm.user_id AND ap.archived_at IS NULL
                     JOIN appointments a        ON a.pkid = ap.appointment_id AND a.archived_at IS NULL
                     JOIN videos v              ON v.pkid = a.video_id AND v.archived_at IS NULL
                     JOIN calendars c           ON c.pkid = a.calendar_id AND c.archived_at IS NULL
                    WHERE lead.user_id = $1 AND lead.is_lead
                      AND tstzrange(lead.starts_at, lead.ends_at, '[)') @> now()
                      AND a.ends_at >= $2
                    ORDER BY a.starts_at, u.display_name
                    LIMIT 2000"#,
                user,
                today,
                zone,
                SHOW_TIME
            )
            .fetch_all(&mut *conn)
            .await?
            .into_iter()
            .map(|r| Row {
                link: opens.contains(r.calendar_id).then_some(r.pkid),
                who: r.display_name,
                name: r.name,
                starts: r.starts,
                ends: r.ends,
                location: r.location,
                video: r.working_title,
            })
            .collect(),
        )
    } else {
        None
    };
    render(MinePage {
        csrf_token: csrf::token(&session).await?,
        zone,
        mine,
        crews,
    })
}
