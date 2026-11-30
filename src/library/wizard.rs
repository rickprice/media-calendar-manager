//! The series wizard, cadences and slots.
//!
//! The wizard makes a new series in one go: pick a series template or start blank, name the
//! series and its primary channel, choose the video template its episodes start from, set the
//! cadence (a cycle and its release times) and the number of slots, then review the laid-out
//! dates and confirm. One transaction creates the series, its cadence and every slot video,
//! each filled from the video template.
//!
//! A series page can later change the cadence (existing slots never move; only slots added
//! later follow the new one) and add more slots after the last episode. A video's page can
//! move it and every later episode of its series by the same amount, when the whole run slips.
//!
//! Release times are typed as example clock times on the primary channel ('2027-01-05 10:00'):
//! in a 7-day cycle that is every Tuesday at 10:00, in a 14-day cycle every other Tuesday, in a
//! monthly cycle the 5th of each month. Slots keep their clock time on the primary channel
//! across daylight saving changes.

use std::collections::HashMap;

use askama::Template;
use axum::{
    extract::{Path, State},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
    Form, Router,
};
use chrono::NaiveDateTime;
use serde::Deserialize;
use sqlx::PgConnection;
use tower_sessions::Session;
use uuid::Uuid;

use super::{copy, video_template_choices, video_templates::parse_local, SCREEN};
use crate::{
    access::{Access, Permission, Scope, Screen},
    admin::SHOW_TIME,
    audit::RequestMeta,
    auth::SignedIn,
    crud::{
        self,
        form::{self, Choice, Field, FieldErrors, FieldKind, FormView, Input},
        write::{self, Need},
        ListResource,
    },
    csrf,
    error::{render, AppError},
    planning::{choice, on, series::Series, videos::Videos},
    AppState,
};

/// The most slots laid out at once, as for a series template.
pub const MAX_SLOTS: i32 = 500;
/// The most release times in one cycle.
const MAX_TIMES: usize = 31;

const WIZARD_PATH: &str = "/series/wizard";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(WIZARD_PATH, get(wizard_page).post(wizard_post))
        .route(
            &format!("{}/{{id}}/cadence", Series::PATH),
            post(set_cadence),
        )
        .route(&format!("{}/{{id}}/slots", Series::PATH), post(add_slots))
        .route(
            &format!("{}/{{id}}/shift-later", Videos::PATH),
            post(shift_later),
        )
}

pub fn explain(constraint: &str) -> Option<&'static str> {
    Some(match constraint {
        "series_title_unique" => "That calendar already has a series with that title.",
        "series_cadences_cycle_ok" => "A cycle must be longer than zero.",
        "cadence_times_unique" => "Two release times fall at the same place in the cycle.",
        "cadence_times_inside_cycle" | "cadence_times_offset_ok" => {
            "Every release time must fall inside its cycle."
        }
        "cadence_times_in_every_month" => {
            "In a monthly cycle, release times fall on days 1 to 28, so every month has them."
        }
        "videos_episode_unique" => "That series already has a video with that episode number.",
        _ => return None,
    })
}

// ===== Cadences, checked before anything is written =====

/// Reads release times typed one per line, as clock times on the primary channel.
pub fn parse_times(text: &str) -> Result<Vec<NaiveDateTime>, &'static str> {
    let mut times = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        times.push(parse_local(line).ok_or("Write each release time as YYYY-MM-DD HH:MM.")?);
    }
    if times.is_empty() {
        return Err("Give at least one release time.");
    }
    if times.len() > MAX_TIMES {
        return Err("Give at most 31 release times in one cycle.");
    }
    times.sort();
    Ok(times)
}

/// None when `cycle` (interval text) and `times` make a cadence the database will take, or
/// words saying why not.
pub async fn check_cadence(
    conn: &mut PgConnection,
    cycle: &str,
    times: &[NaiveDateTime],
) -> Result<Option<&'static str>, sqlx::Error> {
    let valid = sqlx::query_scalar!(
        r#"SELECT pg_input_is_valid($1, 'interval') AS "ok!""#,
        cycle
    )
    .fetch_one(&mut *conn)
    .await?;
    if !valid {
        return Ok(Some(
            "Give the cycle as a length of time, such as 7 days, 14 days or 1 month.",
        ));
    }
    let positive = sqlx::query_scalar!(
        r#"SELECT $1::text::interval > INTERVAL '0' AS "ok!""#,
        cycle
    )
    .fetch_one(&mut *conn)
    .await?;
    if !positive {
        return Ok(Some("A cycle must be longer than zero."));
    }
    let row = sqlx::query!(
        r#"SELECT count(*) = count(DISTINCT o) AS "distinct!",
                  coalesce(bool_and((extract(year FROM c) = 0 AND extract(month FROM c) = 0)
                                    OR o < INTERVAL '28 days'), TRUE) AS "monthly_ok!"
             FROM (SELECT $1::text::interval AS c) i
            CROSS JOIN LATERAL (SELECT t - cadence_cycle_start(t, i.c) AS o
                                  FROM unnest($2::timestamp[]) t) x"#,
        cycle,
        times
    )
    .fetch_one(conn)
    .await?;
    Ok(if !row.distinct {
        Some("Two release times fall at the same place in the cycle.")
    } else if !row.monthly_ok {
        Some("In a monthly cycle, release times fall on days 1 to 28, so every month has them.")
    } else {
        None
    })
}

/// One laid-out slot: its clock time on the primary channel and the same moment in the
/// viewer's zone.
pub struct SlotRow {
    pub n: i64,
    pub clock: String,
    pub yours: String,
}

/// The first `how_many` release times of the cadence (`cycle`, the places in it of `times`)
/// from the earliest of `times`, on a primary channel in `zone`, shown in `yours`.
pub async fn lay_out(
    conn: &mut PgConnection,
    cycle: &str,
    times: &[NaiveDateTime],
    how_many: i32,
    zone: &str,
    yours: &str,
) -> Result<Vec<SlotRow>, sqlx::Error> {
    Ok(sqlx::query!(
        r#"SELECT row_number() OVER (ORDER BY r) AS "n!",
                  to_char(r, $5) AS "clock!",
                  to_char(local_to_utc(r, $3) AT TIME ZONE $4, $5) AS "yours!"
             FROM cadence_slots($1::text::interval,
                                (SELECT array_agg(DISTINCT t - cadence_cycle_start(t, $1::text::interval))
                                   FROM unnest($2::timestamp[]) t),
                                (SELECT min(t) FROM unnest($2::timestamp[]) t), $6) r
            ORDER BY r"#,
        cycle,
        times,
        zone,
        yours,
        SHOW_TIME,
        how_many
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|r| SlotRow {
        n: r.n,
        clock: r.clock,
        yours: r.yours,
    })
    .collect())
}

// ===== The wizard =====

static FIELDS: [Field; 8] = [
    Field {
        name: "series_template_id",
        label: "Series template (optional)",
        kind: FieldKind::Choice,
        required: false,
        help: "Fills in the video template, the number of slots and the description when they are left empty.",
    },
    Field {
        name: "primary_channel_id",
        label: "Primary channel",
        kind: FieldKind::Choice,
        required: true,
        help: "Episodes release here, at clock times in its time zone; its followers get them after their delays.",
    },
    Field {
        name: "title",
        label: "Title",
        kind: FieldKind::Text(200),
        required: true,
        help: "",
    },
    Field {
        name: "video_template_id",
        label: "Episodes start from",
        kind: FieldKind::Choice,
        required: false,
        help: "The video template each slot is made from, on the channel's calendar.",
    },
    Field {
        name: "cycle",
        label: "Cycle",
        kind: FieldKind::Duration,
        required: true,
        help: "How often the pattern repeats: 7 days, 14 days or 1 month.",
    },
    Field {
        name: "release_times",
        label: "Release times",
        kind: FieldKind::Markdown,
        required: true,
        help: "The first release of each time in the cycle, one per line, as YYYY-MM-DD HH:MM on the primary channel's clock. 2027-01-05 10:00 and 2027-01-07 10:00 in a 7-day cycle is Tuesdays and Thursdays at 10:00, starting 5 January.",
    },
    Field {
        name: "slots",
        label: "Slots",
        kind: FieldKind::Int,
        required: false,
        help: "How many episodes to lay out, from 1 to 500.",
    },
    Field {
        name: "description",
        label: "Description",
        kind: FieldKind::Markdown,
        required: false,
        help: "Markdown.",
    },
];

#[derive(Template)]
#[template(path = "library/wizard.html")]
struct WizardPage {
    form: FormView,
    /// The laid-out dates, after a preview with no problems.
    slots: Option<Vec<SlotRow>>,
    /// What the confirm form sends again, as the preview read it.
    values: Vec<(&'static str, String)>,
    channel_zone: String,
    your_zone: String,
    csrf_token: String,
}

/// May the person use the wizard on at least one calendar?
fn can_use(access: &Access) -> bool {
    !access
        .calendars(Screen::Series, Permission::Insert)
        .is_empty()
        && !access
            .calendars(Screen::Videos, Permission::Insert)
            .is_empty()
}

async fn choices(
    conn: &mut PgConnection,
    access: &Access,
) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
    let series_calendars = access.calendars(Screen::Series, Permission::Insert);
    let template_calendars = access.calendars(SCREEN, Permission::View);
    let channels = sqlx::query!(
        r#"SELECT ch.pkid, ch.calendar_id, c.name || ': ' || ch.name || ' (' || tz.code || ')' AS "label!"
             FROM channels ch
             JOIN calendars c ON c.pkid = ch.calendar_id AND c.archived_at IS NULL
             JOIN time_zones tz ON tz.pkid = ch.time_zone_id
            WHERE ch.is_primary AND ch.archived_at IS NULL
            ORDER BY lower(c.name), lower(ch.name)"#
    )
    .fetch_all(&mut *conn)
    .await?;
    let series_templates = sqlx::query!(
        r#"SELECT x.pkid, x.calendar_id, c.name || ': ' || x.name AS "label!"
             FROM series_templates x
             JOIN calendars c ON c.pkid = x.calendar_id AND c.archived_at IS NULL
            WHERE x.archived_at IS NULL
            ORDER BY lower(c.name), lower(x.name)"#
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(HashMap::from([
        (
            "primary_channel_id",
            on(
                &series_calendars,
                channels
                    .into_iter()
                    .map(|r| (r.pkid, r.calendar_id, r.label))
                    .collect(),
            ),
        ),
        (
            "series_template_id",
            on(
                &template_calendars,
                series_templates
                    .into_iter()
                    .map(|r| (r.pkid, r.calendar_id, r.label))
                    .collect(),
            ),
        ),
        (
            "video_template_id",
            video_template_choices(conn, &template_calendars).await?,
        ),
    ]))
}

async fn wizard_page(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
) -> Result<Response, AppError> {
    if !can_use(&signed_in.access) {
        return Err(AppError::Forbidden);
    }
    let mut conn = state.pool.acquire().await?;
    let choices = choices(&mut conn, &signed_in.access).await?;
    drop(conn);
    let csrf_token = csrf::token(&session).await?;
    let values = HashMap::from([("cycle".to_string(), "7 days".to_string())]);
    render(WizardPage {
        form: form::view(
            &FIELDS,
            &values,
            &FieldErrors::new(),
            &choices,
            WIZARD_PATH.to_string(),
            "Preview the dates",
            &csrf_token,
            None,
        ),
        slots: None,
        values: Vec::new(),
        channel_zone: String::new(),
        your_zone: signed_in.user.time_zone.clone(),
        csrf_token,
    })
}

/// What the wizard will make, once the form reads and the template fills the gaps.
struct Plan {
    calendar_id: Uuid,
    channel_id: Uuid,
    zone: String,
    title: String,
    description: String,
    template_id: Uuid,
    cycle: String,
    times: Vec<NaiveDateTime>,
    slots: i32,
}

/// Works the plan out from the form, or says what is missing.
async fn plan(conn: &mut PgConnection, input: &Input) -> Result<Result<Plan, String>, sqlx::Error> {
    let from_series_template = match input.id("series_template_id") {
        Some(id) => sqlx::query!(
            "SELECT calendar_id, video_template_id, default_slots, description
               FROM series_templates WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .fetch_optional(&mut *conn)
        .await?
        .map(|t| {
            (
                t.calendar_id,
                t.video_template_id,
                t.default_slots,
                t.description,
            )
        }),
        None => None,
    };
    let Some(channel) = sqlx::query!(
        "SELECT ch.calendar_id, tz.code AS zone FROM channels ch
           JOIN time_zones tz ON tz.pkid = ch.time_zone_id
          WHERE ch.pkid = $1 AND ch.is_primary AND ch.archived_at IS NULL",
        input.id("primary_channel_id")
    )
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(Err("Pick a primary channel.".into()));
    };
    if let Some((calendar, ..)) = &from_series_template {
        if *calendar != channel.calendar_id {
            return Ok(Err(
                "Pick a series template on the channel's calendar.".into()
            ));
        }
    }
    let Some(template_id) = input
        .id("video_template_id")
        .or(from_series_template.as_ref().map(|t| t.1))
    else {
        return Ok(Err(
            "Pick the video template the episodes start from.".into()
        ));
    };
    let template_calendar = sqlx::query_scalar!(
        "SELECT calendar_id FROM video_templates WHERE pkid = $1 AND archived_at IS NULL",
        template_id
    )
    .fetch_optional(&mut *conn)
    .await?;
    if template_calendar != Some(channel.calendar_id) {
        return Ok(Err(
            "Pick a video template on the channel's calendar.".into()
        ));
    }
    let Some(slots) = input
        .int("slots")
        .or(from_series_template.as_ref().map(|t| t.2))
    else {
        return Ok(Err("Say how many slots to lay out.".into()));
    };
    if !(1..=MAX_SLOTS).contains(&slots) {
        return Ok(Err("Lay out from 1 to 500 slots.".into()));
    }
    let times = match parse_times(&input.text("release_times")) {
        Ok(times) => times,
        Err(message) => return Ok(Err(message.into())),
    };
    let cycle = input.text("cycle");
    if let Some(message) = check_cadence(&mut *conn, &cycle, &times).await? {
        return Ok(Err(message.into()));
    }
    let description = match input
        .opt_text("description")
        .filter(|text| !text.trim().is_empty())
    {
        Some(text) => text,
        None => from_series_template.map(|t| t.3).unwrap_or_default(),
    };
    Ok(Ok(Plan {
        calendar_id: channel.calendar_id,
        channel_id: input.id("primary_channel_id").unwrap_or_default(),
        zone: channel.zone,
        title: input.text("title"),
        description,
        template_id,
        cycle,
        times,
        slots,
    }))
}

/// Previews (no `confirm` in the form) or creates the series (with it).
async fn wizard_post(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Form(raw): Form<HashMap<String, String>>,
) -> Result<Response, AppError> {
    if !can_use(&signed_in.access) {
        return Err(AppError::Forbidden);
    }
    let csrf_token = raw.get("csrf_token").cloned().unwrap_or_default();
    csrf::verify(&session, &csrf_token).await?;
    let zone = signed_in.user.time_zone.clone();
    let mut conn = state.pool.acquire().await?;
    let choices = choices(&mut conn, &signed_in.access).await?;
    let values: HashMap<String, String> = FIELDS
        .iter()
        .map(|f| {
            (
                f.name.to_string(),
                raw.get(f.name).cloned().unwrap_or_default(),
            )
        })
        .collect();
    let draw = |errors: FieldErrors,
                error: Option<String>,
                slots: Option<Vec<SlotRow>>,
                channel_zone: String| {
        let mut form = form::view(
            &FIELDS,
            &values,
            &errors,
            &choices,
            WIZARD_PATH.to_string(),
            "Preview the dates",
            &csrf_token,
            None,
        );
        form.error = error;
        render(WizardPage {
            form,
            values: if slots.is_some() {
                FIELDS
                    .iter()
                    .map(|f| (f.name, values.get(f.name).cloned().unwrap_or_default()))
                    .collect()
            } else {
                Vec::new()
            },
            slots,
            channel_zone,
            your_zone: zone.clone(),
            csrf_token: csrf_token.clone(),
        })
    };
    let input = match form::read(&mut conn, &zone, &FIELDS, &raw, &choices).await? {
        Ok(input) => input,
        Err(errors) => return draw(errors, None, None, String::new()),
    };
    let plan = match plan(&mut conn, &input).await? {
        Ok(plan) => plan,
        Err(message) => return draw(FieldErrors::new(), Some(message), None, String::new()),
    };
    let scope = Scope::Calendar(plan.calendar_id);
    let access = &signed_in.access;
    if !access.allows(Screen::Videos, Permission::Insert, scope)
        || !access.allows(SCREEN, Permission::View, scope)
    {
        return Err(AppError::Forbidden);
    }
    if raw.get("confirm").map(String::as_str) != Some("yes") {
        let slots = lay_out(
            &mut conn,
            &plan.cycle,
            &plan.times,
            plan.slots,
            &plan.zone,
            &zone,
        )
        .await?;
        return draw(FieldErrors::new(), None, Some(slots), plan.zone);
    }
    drop(conn);
    let mut tx = write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        &csrf_token,
        Need::Screen(Screen::Series, Permission::Insert, scope),
    )
    .await?;
    let made = async {
        let series = sqlx::query_scalar!(
            "INSERT INTO series (calendar_id, primary_channel_id, title, description)
             SELECT ch.calendar_id, ch.pkid, $2, $3 FROM channels ch WHERE ch.pkid = $1
             RETURNING pkid",
            plan.channel_id,
            plan.title,
            plan.description,
        )
        .fetch_one(&mut *tx)
        .await?;
        copy::set_cadence(&mut tx, series, &plan.cycle, &plan.times).await?;
        let from = plan.times[0];
        copy::add_slots(&mut tx, series, plan.template_id, plan.slots, from).await?;
        Ok::<_, sqlx::Error>(series)
    }
    .await;
    let result = match made {
        Ok(series) => tx.commit().await.map(|()| series),
        Err(err) => Err(err),
    };
    match result {
        Ok(series) => {
            Ok(Redirect::to(&format!("{}/{series}?notice=saved", Series::PATH)).into_response())
        }
        Err(err) => match write::refusal_message(&err, explain) {
            Some(message) => draw(FieldErrors::new(), Some(message), None, String::new()),
            None => Err(err.into()),
        },
    }
}

// ===== A series' cadence and slots =====

/// The live cadence of a series in words, such as 'Every 7 days: 1 day 10:00, 3 days 10:00
/// into the cycle', with the next release times it gives.
pub struct CadenceView {
    pub cycle: String,
    pub times: Vec<String>,
}

pub async fn cadence_view(
    conn: &mut PgConnection,
    series_id: Uuid,
) -> Result<Option<CadenceView>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT c.cycle::text AS "cycle!", t.offset_in_cycle::text AS "offset!"
             FROM series_cadences c JOIN cadence_times t ON t.cadence_id = c.pkid
            WHERE c.series_id = $1 AND c.archived_at IS NULL
            ORDER BY t.offset_in_cycle"#,
        series_id
    )
    .fetch_all(conn)
    .await?;
    let Some(first) = rows.first() else {
        return Ok(None);
    };
    Ok(Some(CadenceView {
        cycle: first.cycle.clone(),
        times: rows.into_iter().map(|r| r.offset).collect(),
    }))
}

/// The video templates a series' slots can start from: those on its calendar.
pub async fn slot_template_choices(
    conn: &mut PgConnection,
    calendar_id: Uuid,
) -> Result<Vec<Choice>, sqlx::Error> {
    Ok(sqlx::query!(
        "SELECT pkid, name FROM video_templates
          WHERE calendar_id = $1 AND archived_at IS NULL ORDER BY lower(name)",
        calendar_id
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|t| choice(t.pkid, t.name))
    .collect())
}

/// Shows a record page again with `message`, or goes back to it with a notice.
async fn done<R: crud::Resource>(
    state: &AppState,
    signed_in: &SignedIn,
    csrf_token: &str,
    id: Uuid,
    result: Result<Result<(), String>, sqlx::Error>,
) -> Result<Response, AppError> {
    match result {
        Ok(Ok(())) => Ok(Redirect::to(&format!("{}/{id}?notice=saved", R::PATH)).into_response()),
        Ok(Err(message)) => {
            crud::record_page::<R>(&state.pool, signed_in, csrf_token, id, None, Some(message))
                .await
        }
        Err(err) => match write::refusal_message(&err, explain) {
            Some(message) => {
                crud::record_page::<R>(&state.pool, signed_in, csrf_token, id, None, Some(message))
                    .await
            }
            None => Err(err.into()),
        },
    }
}

#[derive(Debug, Deserialize)]
pub struct CadenceForm {
    pub csrf_token: String,
    pub cycle: String,
    pub release_times: String,
}

/// Gives a series a new cadence: Series modify. Existing slots stay where they are.
async fn set_cadence(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    Form(form): Form<CadenceForm>,
) -> Result<Response, AppError> {
    let scope = crud::stored_scope::<Series>(&state.pool, id).await?;
    let mut tx = write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        &form.csrf_token,
        Need::Screen(Screen::Series, Permission::Modify, scope),
    )
    .await?;
    let cycle = form.cycle.trim();
    let outcome = async {
        let times = match parse_times(&form.release_times) {
            Ok(times) => times,
            Err(message) => return Ok(Err(message.to_string())),
        };
        if let Some(message) = check_cadence(&mut tx, cycle, &times).await? {
            return Ok(Err(message.to_string()));
        }
        copy::set_cadence(&mut tx, id, cycle, &times).await?;
        Ok(Ok(()))
    }
    .await;
    let result = match outcome {
        Ok(Ok(())) => tx.commit().await.map(Ok),
        other => other,
    };
    done::<Series>(&state, &signed_in, &form.csrf_token, id, result).await
}

#[derive(Debug, Deserialize)]
pub struct SlotsForm {
    pub csrf_token: String,
    pub how_many: String,
    pub video_template_id: Uuid,
}

/// Adds slots after a series' last episode, from its cadence: Videos insert and Templates view
/// on its calendar.
async fn add_slots(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    Form(form): Form<SlotsForm>,
) -> Result<Response, AppError> {
    let scope = crud::stored_scope::<Series>(&state.pool, id).await?;
    if !signed_in.access.allows(SCREEN, Permission::View, scope) {
        return Err(AppError::Forbidden);
    }
    let mut tx = write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        &form.csrf_token,
        Need::Screen(Screen::Videos, Permission::Insert, scope),
    )
    .await?;
    let outcome = async {
        let how_many = match form.how_many.trim().parse::<i32>() {
            Ok(n) if (1..=MAX_SLOTS).contains(&n) => n,
            _ => return Ok(Err("Add from 1 to 500 slots.".to_string())),
        };
        if cadence_view(&mut tx, id).await?.is_none() {
            return Ok(Err("Give the series a cadence first.".to_string()));
        }
        let from = copy::next_slot_from(&mut tx, id).await?;
        let made = copy::add_slots(&mut tx, id, form.video_template_id, how_many, from).await?;
        if made.is_empty() {
            return Ok(Err(
                "Pick a video template on the series' calendar.".to_string()
            ));
        }
        Ok(Ok(()))
    }
    .await;
    let result = match outcome {
        Ok(Ok(())) => tx.commit().await.map(Ok),
        other => other,
    };
    done::<Series>(&state, &signed_in, &form.csrf_token, id, result).await
}

#[derive(Debug, Deserialize)]
pub struct ShiftForm {
    pub csrf_token: String,
    pub by: String,
}

/// Moves a video and every later live episode of its series by the same length of time, on the
/// primary channel's clock ('2 days', '-1 week'): Videos modify. Each keeps its clock time
/// when the shift is in whole days.
async fn shift_later(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    Form(form): Form<ShiftForm>,
) -> Result<Response, AppError> {
    let scope = crud::stored_scope::<Videos>(&state.pool, id).await?;
    let mut tx = write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        &form.csrf_token,
        Need::Screen(Screen::Videos, Permission::Modify, scope),
    )
    .await?;
    let by = form.by.trim();
    let outcome = async {
        let valid = sqlx::query_scalar!(r#"SELECT pg_input_is_valid($1, 'interval') AS "ok!""#, by)
            .fetch_one(&mut *tx)
            .await?;
        if by.is_empty() || !valid {
            return Ok(Err(
                "Give a length of time, such as 2 days, or -1 day to move earlier.".to_string(),
            ));
        }
        shift_from(&mut tx, id, by).await?;
        Ok(Ok(()))
    }
    .await;
    let result = match outcome {
        Ok(Ok(())) => tx.commit().await.map(Ok),
        other => other,
    };
    done::<Videos>(&state, &signed_in, &form.csrf_token, id, result).await
}

/// Moves live video `video_id` and every live episode of its series released at or after it by
/// `by` (interval text, already checked), on the primary channel's clock.
pub async fn shift_from(
    conn: &mut PgConnection,
    video_id: Uuid,
    by: &str,
) -> Result<u64, sqlx::Error> {
    let done = sqlx::query!(
        "UPDATE videos v SET release_local = v.release_local + $2::text::interval
           FROM videos this
          WHERE this.pkid = $1 AND this.archived_at IS NULL
            AND v.series_id = this.series_id AND v.archived_at IS NULL
            AND v.release_local >= this.release_local",
        video_id,
        by
    )
    .execute(conn)
    .await?;
    Ok(done.rows_affected())
}
