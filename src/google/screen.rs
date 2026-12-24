//! The Calendar sync page: which Google calendars are in use and how the last read went, a
//! button to read them now, and what was done in Google that waits for a person.
//!
//! Access: the Calendar sync screen on the calendar, view to see and modify to press or answer.
//! An answer that changes a shoot also needs what that takes on Appointments there: insert to
//! add one, modify to change it, delete to archive it. So nobody can do more by way of Google
//! than their role allows here.

use std::collections::HashMap;

use askama::Template;
use axum::{
    extract::{Path, Query, State},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
    Form, Router,
};
use serde::Deserialize;
use sqlx::PgPool;
use tower_sessions::Session;
use uuid::Uuid;

use super::sync::{self, Change};
use crate::{
    access::{Access, Calendars, Permission, Scope, Screen},
    admin::SHOW_TIME,
    audit::RequestMeta,
    auth::SignedIn,
    crud::{
        form::Choice,
        write::{self, Need},
    },
    csrf,
    error::{render, AppError},
    planning::{can_open, video_choices, video_scope, viewable},
    shoots::appointments,
    AppState,
};

pub const PATH: &str = "/calendar-sync";
const SCREEN: Screen = Screen::CalendarSync;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(PATH, get(show))
        .route("/calendar-sync/pull", post(pull))
        .route("/calendar-sync/questions/{id}", post(answer))
        .route("/calendar-sync/new/{id}", post(decide))
}

/// A Google calendar in use.
struct GoogleCalendar {
    name: String,
    /// "Main brand: Shoots and other appointments", one per route.
    gets: Vec<String>,
    takes_changes: bool,
    last_read: String,
    problem: Option<String>,
    /// Events Google wouldn't take.
    refused: i64,
}

/// Something done in Google to a shoot, to decide on.
struct Question {
    id: Uuid,
    appointment_id: Uuid,
    appointment: String,
    video: String,
    calendar: String,
    asked: String,
    question: String,
    reason: String,
    /// What it says here and what Google wanted: (part, here, in Google).
    parts: Vec<(&'static str, String, String)>,
    can_accept: bool,
    can_keep: bool,
}

/// A new event in Google, to add or dismiss.
struct Find {
    id: Uuid,
    google_calendar: String,
    name: String,
    when: String,
    location: String,
    notes: String,
    video_id: String,
    can_decide: bool,
}

#[derive(Template)]
#[template(path = "calendar_sync.html")]
struct SyncPage {
    csrf_token: String,
    set_up: bool,
    is_admin: bool,
    can_pull: bool,
    minutes: Option<i32>,
    zone: String,
    notice: Option<String>,
    error: Option<String>,
    calendars: Vec<GoogleCalendar>,
    questions: Vec<Question>,
    finds: Vec<Find>,
    /// The videos the person may add an appointment to.
    videos: Vec<Choice>,
}

/// The Google calendars that get anything from a calendar in `calendars`.
async fn in_use(pool: &PgPool, calendars: &Calendars) -> Result<Vec<Uuid>, sqlx::Error> {
    let (all, ids) = binds(calendars);
    sqlx::query_scalar!(
        "SELECT g.pkid FROM google_calendars g
          WHERE g.archived_at IS NULL
            AND EXISTS (SELECT 1 FROM google_routes r
                         WHERE r.google_calendar_id = g.pkid AND r.archived_at IS NULL
                           AND ($1 OR r.calendar_id = ANY($2)))
          ORDER BY lower(g.name)",
        all,
        &ids
    )
    .fetch_all(pool)
    .await
}

fn binds(calendars: &Calendars) -> (bool, Vec<Uuid>) {
    match calendars {
        Calendars::All => (true, Vec::new()),
        Calendars::Only(ids) => (false, ids.clone()),
    }
}

fn changing(access: &Access) -> Calendars {
    access.calendars(SCREEN, Permission::Modify)
}

#[derive(Default)]
struct Shown {
    notice: Option<String>,
    error: Option<String>,
}

#[derive(Deserialize)]
struct Done {
    done: Option<String>,
}

async fn show(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    Query(query): Query<Done>,
) -> Result<Response, AppError> {
    let notice = match query.done.as_deref() {
        Some("added") => Some("Added. Its event in Google is now kept in step."),
        Some("dismissed") => Some("Dismissed. The event stays in Google, and isn't offered again."),
        Some("accepted") => Some("Done, as in Google."),
        Some("kept") => Some("Kept as it is here. Google is put right in a few seconds."),
        _ => None,
    };
    let shown = Shown {
        notice: notice.map(str::to_string),
        error: None,
    };
    page(&state, &signed_in, &session, shown).await
}

async fn page(
    state: &AppState,
    signed_in: &SignedIn,
    session: &Session,
    shown: Shown,
) -> Result<Response, AppError> {
    let access = &signed_in.access;
    if !can_open(access, SCREEN) {
        return Err(AppError::Forbidden);
    }
    let zone = signed_in.user.time_zone.clone();
    let seen = viewable(access, SCREEN);
    let mine = changing(access);
    let visible = in_use(&state.pool, &seen).await?;
    let changeable = in_use(&state.pool, &mine).await?;
    let (all_seen, seen_ids) = binds(&seen);
    let mut conn = state.pool.acquire().await?;

    let minutes = sqlx::query_scalar!("SELECT google_pull_minutes FROM app_settings")
        .fetch_one(&mut *conn)
        .await?;

    let mut gets: HashMap<Uuid, Vec<String>> = HashMap::new();
    let routes = sqlx::query!(
        r#"SELECT r.google_calendar_id, c.name || ': ' || k.label AS "gets!"
             FROM google_routes r
             JOIN calendars c ON c.pkid = r.calendar_id AND c.archived_at IS NULL
             JOIN google_entry_groups k ON k.pkid = r.group_id
            WHERE r.archived_at IS NULL AND ($1 OR r.calendar_id = ANY($2))
            ORDER BY lower(c.name), k.sort_order"#,
        all_seen,
        &seen_ids
    )
    .fetch_all(&mut *conn)
    .await?;
    for route in routes {
        gets.entry(route.google_calendar_id)
            .or_default()
            .push(route.gets);
    }
    let calendars = sqlx::query!(
        r#"SELECT pkid, name, takes_changes, last_error,
                  coalesce(to_char(last_pulled_at AT TIME ZONE $2, $3), 'Not yet') AS "last_read!",
                  (SELECT count(*) FROM google_events e
                    WHERE e.google_calendar_id = g.pkid AND e.archived_at IS NULL
                      AND e.push_error IS NOT NULL) AS "refused!"
             FROM google_calendars g WHERE pkid = ANY($1) ORDER BY lower(name)"#,
        &visible,
        zone,
        SHOW_TIME
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|g| GoogleCalendar {
        gets: gets.remove(&g.pkid).unwrap_or_default(),
        name: g.name,
        takes_changes: g.takes_changes,
        last_read: g.last_read,
        problem: g.last_error,
        refused: g.refused,
    })
    .collect();

    // A shoot's details also need the Appointments screen on its calendar.
    let shoots = viewable(access, Screen::Appointments);
    let questions = sqlx::query!(
        r#"SELECT q.pkid, q.calendar_id, q.question, q.reason, a.pkid AS appointment_id,
                  a.name AS name_here, v.working_title, c.name AS calendar,
                  to_char(q.asked_at AT TIME ZONE $1, $2) AS "asked!",
                  to_char(a.starts_at AT TIME ZONE $1, $2) || ' to '
                    || to_char(a.ends_at AT TIME ZONE $1, $2) AS "times_here!",
                  coalesce(a.location, '') AS "location_here!", a.notes AS notes_here,
                  q.name, q.location, q.notes,
                  to_char(q.starts_at AT TIME ZONE $1, $2) || ' to '
                    || to_char(q.ends_at AT TIME ZONE $1, $2) AS times
             FROM google_questions q
             JOIN google_events e ON e.pkid = q.google_event_id AND e.archived_at IS NULL
             JOIN appointments a ON a.pkid = e.appointment_id AND a.archived_at IS NULL
             JOIN videos v ON v.pkid = a.video_id
             JOIN calendars c ON c.pkid = q.calendar_id
            WHERE q.answered_at IS NULL ORDER BY q.asked_at"#,
        zone,
        SHOW_TIME
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .filter(|q| seen.contains(q.calendar_id) && shoots.contains(q.calendar_id))
    .map(|q| {
        let scope = Scope::Calendar(q.calendar_id);
        let can_keep = access.allows(SCREEN, Permission::Modify, scope);
        let parts = [
            ("Name", q.name_here.clone(), q.name),
            ("Time", q.times_here, q.times),
            ("Location", q.location_here, q.location),
            ("Notes", q.notes_here, q.notes),
        ]
        .into_iter()
        .filter_map(|(part, here, there)| there.map(|there| (part, here, there)))
        .collect();
        Question {
            id: q.pkid,
            appointment_id: q.appointment_id,
            appointment: q.name_here,
            video: q.working_title,
            calendar: q.calendar,
            asked: q.asked,
            can_accept: can_keep
                && access.allows(Screen::Appointments, accepting(&q.question), scope),
            can_keep,
            question: q.question,
            reason: q.reason,
            parts,
        }
    })
    .collect();

    let finds: Vec<Find> = sqlx::query!(
        r#"SELECT f.pkid, f.google_calendar_id, g.name AS google_calendar, f.name, f.location,
                  f.notes, f.video_id,
                  to_char(f.starts_at AT TIME ZONE $2, $3) || ' to '
                    || to_char(f.ends_at AT TIME ZONE $2, $3) AS "when!"
             FROM google_finds f JOIN google_calendars g ON g.pkid = f.google_calendar_id
            WHERE f.decided_at IS NULL AND f.google_calendar_id = ANY($1)
            ORDER BY f.starts_at"#,
        &visible,
        zone,
        SHOW_TIME
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|f| Find {
        id: f.pkid,
        can_decide: changeable.contains(&f.google_calendar_id),
        google_calendar: f.google_calendar,
        name: f.name,
        when: f.when,
        location: f.location,
        notes: f.notes,
        video_id: f.video_id.map(|v| v.to_string()).unwrap_or_default(),
    })
    .collect();
    let videos = if finds.is_empty() {
        Vec::new()
    } else {
        video_choices(
            &mut conn,
            &access.calendars(Screen::Appointments, Permission::Insert),
        )
        .await?
    };

    render(SyncPage {
        csrf_token: csrf::token(session).await?,
        set_up: state.google.is_some(),
        is_admin: access.is_admin(),
        can_pull: state.google.is_some() && !changeable.is_empty(),
        minutes,
        zone,
        notice: shown.notice,
        error: shown.error,
        calendars,
        questions,
        finds,
        videos,
    })
}

/// What doing as Google wanted takes on Appointments.
fn accepting(question: &str) -> Permission {
    if question == "deleted" {
        Permission::Delete
    } else {
        Permission::Modify
    }
}

#[derive(Deserialize)]
struct CsrfForm {
    csrf_token: String,
}

/// "Read Google now", for every Google calendar that gets something from a calendar the person
/// may sync.
async fn pull(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    Form(form): Form<CsrfForm>,
) -> Result<Response, AppError> {
    csrf::verify(&session, &form.csrf_token).await?;
    let mine = changing(&signed_in.access);
    if mine.is_empty() {
        return Err(AppError::Forbidden);
    }
    let Some(google) = &state.google else {
        return Err(AppError::BadRequest);
    };
    let which = in_use(&state.pool, &mine).await?;
    let done = sync::pull(&state.pool, google, &which).await?;
    let shown = Shown {
        notice: (done.read > 0).then(|| {
            format!(
                "Read {} Google {}. Shoots changed here: {}. New things to decide on: {}.",
                done.read,
                if done.read == 1 {
                    "calendar"
                } else {
                    "calendars"
                },
                done.changed,
                done.waiting
            )
        }),
        error: (!done.failed.is_empty()).then(|| {
            done.failed
                .iter()
                .map(|(name, why)| format!("{name}: {why}"))
                .collect::<Vec<_>>()
                .join(" ")
        }),
    };
    page(&state, &signed_in, &session, shown).await
}

#[derive(Deserialize)]
struct AnswerForm {
    csrf_token: String,
    /// `accept` (do as in Google) or `keep` (as it is here).
    action: String,
}

async fn answer(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    Form(form): Form<AnswerForm>,
) -> Result<Response, AppError> {
    let accept = match form.action.as_str() {
        "accept" => true,
        "keep" => false,
        _ => return Err(AppError::BadRequest),
    };
    let calendar_id = sqlx::query_scalar!(
        "SELECT calendar_id FROM google_questions WHERE pkid = $1",
        id
    )
    .fetch_optional(&state.pool)
    .await?
    .ok_or(AppError::NotFound)?;
    let scope = Scope::Calendar(calendar_id);
    let mut tx = write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        &form.csrf_token,
        Need::Screen(SCREEN, Permission::Modify, scope),
    )
    .await?;
    let question = sqlx::query!(
        r#"SELECT q.question, q.name, q.starts_at, q.ends_at, q.location, q.notes,
                  e.pkid AS link, e.appointment_id AS "appointment_id!"
             FROM google_questions q JOIN google_events e ON e.pkid = q.google_event_id
            WHERE q.pkid = $1 AND q.answered_at IS NULL FOR UPDATE OF q, e"#,
        id
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(q) = question else {
        // Someone else answered first, or a newer change in Google replaced it.
        drop(tx);
        let shown = Shown {
            error: Some("That was already settled.".into()),
            ..Shown::default()
        };
        return page(&state, &signed_in, &session, shown).await;
    };
    let deleted = q.question == "deleted";
    if accept {
        signed_in
            .access
            .require(Screen::Appointments, accepting(&q.question), scope)?;
        let result = if deleted {
            // The next push sees it is archived and closes its Google side.
            sqlx::query!(
                "UPDATE appointments SET archived_at = now()
                  WHERE pkid = $1 AND archived_at IS NULL",
                q.appointment_id
            )
            .execute(&mut *tx)
            .await
            .map(|_| ())
        } else {
            let change = Change {
                name: q.name,
                times: q.starts_at.zip(q.ends_at),
                location: q.location,
                notes: q.notes,
            };
            change.apply(&mut tx, q.appointment_id).await
        };
        if let Err(err) = result {
            drop(tx);
            let message = write::refusal_message(&err, appointments::explain)
                .ok_or(AppError::Database(err))?;
            let shown = Shown {
                error: Some(message),
                ..Shown::default()
            };
            return page(&state, &signed_in, &session, shown).await;
        }
        sync::settle(&mut tx, q.link, true).await?;
    } else if deleted {
        // The deleted event is finished with; the next push makes a new one.
        sync::close(&mut tx, q.link).await?;
    } else {
        sync::settle(&mut tx, q.link, false).await?;
    }
    tx.commit().await?;
    let done = if accept { "accepted" } else { "kept" };
    Ok(Redirect::to(&format!("{PATH}?done={done}")).into_response())
}

#[derive(Deserialize)]
struct DecideForm {
    csrf_token: String,
    /// `add` or `dismiss`.
    action: String,
    #[serde(default)]
    video_id: String,
    #[serde(default)]
    name: String,
}

/// Adds a new event in Google as an appointment for the picked video, or dismisses it.
async fn decide(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    Form(form): Form<DecideForm>,
) -> Result<Response, AppError> {
    let add = match form.action.as_str() {
        "add" => true,
        "dismiss" => false,
        _ => return Err(AppError::BadRequest),
    };
    let google_calendar_id = sqlx::query_scalar!(
        "SELECT google_calendar_id FROM google_finds WHERE pkid = $1",
        id
    )
    .fetch_optional(&state.pool)
    .await?
    .ok_or(AppError::NotFound)?;
    // The event belongs to no calendar of ours yet: any that uses this Google calendar will do.
    let may_open = in_use(&state.pool, &changing(&signed_in.access))
        .await?
        .contains(&google_calendar_id);
    let mut tx = write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        &form.csrf_token,
        Need::OwnList { may_open },
    )
    .await?;
    let open = sqlx::query_scalar!(
        "SELECT pkid FROM google_finds WHERE pkid = $1 AND decided_at IS NULL FOR UPDATE",
        id
    )
    .fetch_optional(&mut *tx)
    .await?;
    let refused = |message: &str| Shown {
        error: Some(message.to_string()),
        ..Shown::default()
    };
    if open.is_none() {
        drop(tx);
        let shown = refused("That was already settled.");
        return page(&state, &signed_in, &session, shown).await;
    }
    if !add {
        sqlx::query!(
            "UPDATE google_finds SET decided_at = now() WHERE pkid = $1",
            id
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        return Ok(Redirect::to(&format!("{PATH}?done=dismissed")).into_response());
    }

    let video = Uuid::parse_str(&form.video_id).ok();
    let name = form.name.trim();
    if video.is_none() || name.is_empty() || name.chars().count() > 200 {
        drop(tx);
        let shown =
            refused("Pick the video it is for, and give it a name of up to 200 characters.");
        return page(&state, &signed_in, &session, shown).await;
    }
    let scope = video_scope(&mut tx, video)
        .await?
        .ok_or(AppError::NotFound)?;
    signed_in
        .access
        .require(Screen::Appointments, Permission::Insert, scope)?;
    let added = sqlx::query_scalar!(
        "INSERT INTO appointments (calendar_id, video_id, name, starts_at, ends_at, location, notes)
         SELECT v.calendar_id, v.pkid, $3, f.starts_at, f.ends_at, nullif(f.location, ''), f.notes
           FROM videos v, google_finds f WHERE v.pkid = $1 AND f.pkid = $2
         RETURNING pkid",
        video,
        id,
        name
    )
    .fetch_one(&mut *tx)
    .await;
    let appointment = match added {
        Ok(appointment) => appointment,
        Err(err) => {
            drop(tx);
            let message = write::refusal_message(&err, appointments::explain)
                .ok_or(AppError::Database(err))?;
            return page(&state, &signed_in, &session, refused(&message)).await;
        }
    };
    sync::adopt(&mut tx, id, appointment).await?;
    tx.commit().await?;
    Ok(Redirect::to(&format!("{PATH}?done=added")).into_response())
}
