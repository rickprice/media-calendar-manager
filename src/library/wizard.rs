//! The series wizard, cadences and slots.
//!
//! A cadence is a release rule typed in English ("every Monday at 10:00", "the first and third
//! Wednesday of the month at 18:00", see [`super::rule`]) and the video template its slots
//! start from. A series can have several, so Mondays can use one template and Fridays another.
//! Rules count on the series' clock (its time zone) from the series' start, and stop at its
//! end. How many episodes that plans is worked out from the rules, never stored.
//!
//! The wizard makes a new series in one go: pick a series template or start blank, name the
//! series, its primary channel, time zone, start and optional end, give up to three cadences,
//! then review the laid-out dates and confirm. With an end, every slot up to it is laid out;
//! without one, the number asked for. One transaction creates the series, its cadences and every
//! slot video, each filled from its cadence's template.
//!
//! A series page can later add or retire cadences (slots already laid out never move; only
//! slots added later follow the new rules) and add more slots after the last episode. A video's
//! page can move it and every later episode of its series by the same amount, when the whole run
//! slips.
//!
//! While planning, the schedule stays put but what goes in each slot changes: a series page can
//! move an episode into another episode's slot ([`move_to_slot`]). The episodes in between each
//! step one slot towards the gap, so every slot stays filled and none is added. The episode
//! number belongs to the slot, so a video takes the number of the slot it moves into, and its
//! episode folder on the NAS is renamed to match (see [`move_to_slot`] and [`rename_on_nas`]).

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

use super::{copy, rule::Rule, video_template_choices, SCREEN};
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
    planning::{
        choice, on,
        series::{insert_series, new_series_values, zone_choices, Series},
        videos::Videos,
    },
    AppState,
};

/// The most slots laid out at once, as for a series template.
pub const MAX_SLOTS: i32 = 500;
/// How many cadences the wizard takes; a series page can add more.
const WIZARD_CADENCES: usize = 3;

const WIZARD_PATH: &str = "/series/wizard";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(WIZARD_PATH, get(wizard_page).post(wizard_post))
        .route(
            &format!("{}/{{id}}/cadences", Series::PATH),
            post(add_cadence),
        )
        .route(
            &format!("{}/{{id}}/cadences/{{cadence}}/archive", Series::PATH),
            post(archive_cadence),
        )
        .route(&format!("{}/{{id}}/slots", Series::PATH), post(add_slots))
        .route(
            &format!("{}/{{id}}/shift-later", Videos::PATH),
            post(shift_later),
        )
        .route(
            &format!("{}/{{id}}/move-to-slot", Videos::PATH),
            post(move_to_slot_post),
        )
        .route(
            &format!("{}/move-to-slot", Videos::PATH),
            post(move_picked_post),
        )
}

pub fn explain(constraint: &str) -> Option<&'static str> {
    Some(match constraint {
        "series_title_unique" => "That calendar already has a series with that title.",
        "series_dates_ok" => "A series ends after it starts.",
        "series_on_a_primary" => {
            "A series releases on a primary channel of its own calendar, not a follower."
        }
        "cadences_template_on_calendar" => "Pick a video template on the series' calendar.",
        "videos_episode_unique" => "That series already has a video with that episode number.",
        "videos_folder_path_unique" => {
            "Another video already has a folder by that name in that slot, so the move would \
             make them share one. Rename one of the folders first. Nothing moved."
        }
        _ => return None,
    })
}

// ===== Laying slots out =====

/// One laid-out slot: its clock time on the series' clock, the same moment in the viewer's
/// zone, and the template it starts from.
pub struct SlotRow {
    pub n: i64,
    pub clock: String,
    pub yours: String,
    pub template: String,
}

/// The slots `slots` of series `series_id` (from [`copy::slots_from`]), shown on its clock and
/// in `yours`.
async fn show_slots(
    conn: &mut PgConnection,
    series_id: Uuid,
    slots: &[(NaiveDateTime, Uuid)],
    yours: &str,
) -> Result<Vec<SlotRow>, sqlx::Error> {
    let (at, templates): (Vec<NaiveDateTime>, Vec<Uuid>) = slots.iter().copied().unzip();
    Ok(sqlx::query!(
        r#"SELECT x.n AS "n!", to_char(x.at, $5) AS "clock!",
                  to_char(local_to_utc(x.at, tz.code) AT TIME ZONE $4, $5) AS "yours!",
                  t.name AS template
             FROM unnest($2::timestamp[], $3::uuid[]) WITH ORDINALITY AS x(at, template_id, n)
             JOIN video_templates t ON t.pkid = x.template_id
             JOIN series s ON s.pkid = $1
             JOIN time_zones tz ON tz.pkid = s.time_zone_id
            ORDER BY x.n"#,
        series_id,
        &at,
        &templates,
        yours,
        SHOW_TIME
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|r| SlotRow {
        n: r.n,
        clock: r.clock,
        yours: r.yours,
        template: r.template,
    })
    .collect())
}

/// The slots to lay out from `from_local`: the next `how_many`, or with None every one up to
/// the series' end. Words instead when that is more than [`MAX_SLOTS`] or none at all.
async fn slots_to_add(
    conn: &mut PgConnection,
    series_id: Uuid,
    from_local: NaiveDateTime,
    how_many: Option<i32>,
) -> Result<Result<Vec<(NaiveDateTime, Uuid)>, String>, sqlx::Error> {
    let slots = copy::slots_from(conn, series_id, from_local, how_many, MAX_SLOTS + 1).await?;
    Ok(if slots.is_empty() {
        Err("The cadences give no release dates between the series' start and end.".into())
    } else if slots.len() > MAX_SLOTS as usize {
        Err(format!(
            "That is more than {MAX_SLOTS} episodes at once. Give a number of slots, or an earlier end."
        ))
    } else {
        Ok(slots)
    })
}

// ===== The wizard =====

static FIELDS: [Field; 14] = [
    Field {
        name: "series_template_id",
        label: "Series template (optional)",
        kind: FieldKind::Choice,
        required: false,
        help: "Fills in the cadences' video template, the number of slots and the description when they are left empty.",
    },
    Field {
        name: "primary_channel_id",
        label: "Primary channel",
        kind: FieldKind::Choice,
        required: true,
        help: "Episodes release here; its followers get them after their delays.",
    },
    Field {
        name: "title",
        label: "Title",
        kind: FieldKind::Text(200),
        required: true,
        help: "",
    },
    Field {
        name: "time_zone_id",
        label: "Time zone",
        kind: FieldKind::Choice,
        required: true,
        help: "The series' clock: releases, delays, upload leads, deadlines and cadences all count on it.",
    },
    Field {
        name: "starts_at",
        label: "Starts",
        kind: FieldKind::LocalTime,
        required: true,
        help: "On the series' clock. The first episode is the cadences' first date from here.",
    },
    Field {
        name: "ends_at",
        label: "Ends (optional)",
        kind: FieldKind::LocalTime,
        required: false,
        help: "On the series' clock. With an end, every episode up to it is laid out.",
    },
    Field {
        name: "rule_1",
        label: "Cadence",
        kind: FieldKind::Text(200),
        required: true,
        help: "In English: every Monday at 10:00, every other Friday at 6pm, the first and third Wednesday of the month at 18:00, the 1st of every month at 9am.",
    },
    Field {
        name: "template_1",
        label: "Its episodes start from",
        kind: FieldKind::Choice,
        required: false,
        help: "The video template for this cadence's slots, on the channel's calendar.",
    },
    Field {
        name: "rule_2",
        label: "Second cadence (optional)",
        kind: FieldKind::Text(200),
        required: false,
        help: "Another rule with its own template, such as every Friday at 18:00.",
    },
    Field {
        name: "template_2",
        label: "Its episodes start from",
        kind: FieldKind::Choice,
        required: false,
        help: "",
    },
    Field {
        name: "rule_3",
        label: "Third cadence (optional)",
        kind: FieldKind::Text(200),
        required: false,
        help: "",
    },
    Field {
        name: "template_3",
        label: "Its episodes start from",
        kind: FieldKind::Choice,
        required: false,
        help: "",
    },
    Field {
        name: "slots",
        label: "Slots",
        kind: FieldKind::Int,
        required: false,
        help: "How many episodes to lay out, from 1 to 500. Leave empty with an end to lay out every one up to it.",
    },
    Field {
        name: "description",
        label: "Description",
        kind: FieldKind::Markdown,
        required: false,
        help: "Markdown.",
    },
];

/// One cadence as the wizard read it, said back in English.
pub struct PlannedCadence {
    pub rule: String,
    pub template: String,
}

#[derive(Template)]
#[template(path = "library/wizard.html")]
struct WizardPage {
    form: FormView,
    /// The cadences as read and the laid-out dates, after a preview with no problems.
    cadences: Vec<PlannedCadence>,
    slots: Option<Vec<SlotRow>>,
    /// What the confirm form sends again, as the preview read it.
    values: Vec<(&'static str, String)>,
    series_zone: String,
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
        r#"SELECT ch.pkid, ch.calendar_id, c.name || ': ' || ch.name AS "label!"
             FROM channels ch
             JOIN calendars c ON c.pkid = ch.calendar_id AND c.archived_at IS NULL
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
    let video_templates = video_template_choices(&mut *conn, &template_calendars).await?;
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
        ("time_zone_id", zone_choices(conn).await?),
        ("template_1", video_templates.clone()),
        ("template_2", video_templates.clone()),
        ("template_3", video_templates),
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
    let values = new_series_values(&mut conn, &signed_in.user.time_zone).await?;
    drop(conn);
    let csrf_token = csrf::token(&session).await?;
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
        cadences: Vec::new(),
        slots: None,
        values: Vec::new(),
        series_zone: String::new(),
        your_zone: signed_in.user.time_zone.clone(),
        csrf_token,
    })
}

/// What the wizard will make, once the form reads and the series template fills the gaps.
struct Plan {
    calendar_id: Uuid,
    description: String,
    /// Each cadence as typed, as read, and its template.
    cadences: Vec<(String, Rule, Uuid)>,
    how_many: Option<i32>,
}

/// Works the plan out from the form, or says what is missing.
async fn plan(conn: &mut PgConnection, input: &Input) -> Result<Result<Plan, String>, sqlx::Error> {
    let from_series_template = match input.id("series_template_id") {
        Some(id) => {
            sqlx::query!(
                "SELECT calendar_id, video_template_id, default_slots, description
               FROM series_templates WHERE pkid = $1 AND archived_at IS NULL",
                id
            )
            .fetch_optional(&mut *conn)
            .await?
        }
        None => None,
    };
    let Some(calendar_id) = sqlx::query_scalar!(
        "SELECT calendar_id FROM channels
          WHERE pkid = $1 AND is_primary AND archived_at IS NULL",
        input.id("primary_channel_id")
    )
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(Err("Pick a primary channel.".into()));
    };
    if let Some(t) = &from_series_template {
        if t.calendar_id != calendar_id {
            return Ok(Err(
                "Pick a series template on the channel's calendar.".into()
            ));
        }
    }
    let mut cadences = Vec::new();
    for n in 1..=WIZARD_CADENCES {
        let text = input.text(&format!("rule_{n}"));
        if text.trim().is_empty() {
            continue;
        }
        let rule = match Rule::parse(&text) {
            Ok(rule) => rule,
            Err(message) => return Ok(Err(format!("Cadence {n}: {message}"))),
        };
        let Some(template_id) = input
            .id(&format!("template_{n}"))
            .or(from_series_template.as_ref().map(|t| t.video_template_id))
        else {
            return Ok(Err(format!(
                "Cadence {n}: pick the video template its episodes start from."
            )));
        };
        cadences.push((text.trim().to_string(), rule, template_id));
    }
    if cadences.is_empty() {
        return Ok(Err(
            "Give at least one cadence, such as every Monday at 10:00.".into(),
        ));
    }
    let has_end = input.local_time("ends_at").is_some();
    let how_many = input.int("slots").or(if has_end {
        None
    } else {
        from_series_template.as_ref().map(|t| t.default_slots)
    });
    match how_many {
        None if !has_end => {
            return Ok(Err(
                "Say how many slots to lay out, or give the series an end.".into(),
            ))
        }
        Some(n) if !(1..=MAX_SLOTS).contains(&n) => {
            return Ok(Err("Lay out from 1 to 500 slots.".into()))
        }
        _ => {}
    }
    let description = match input
        .opt_text("description")
        .filter(|text| !text.trim().is_empty())
    {
        Some(text) => text,
        None => from_series_template
            .map(|t| t.description)
            .unwrap_or_default(),
    };
    Ok(Ok(Plan {
        calendar_id,
        description,
        cadences,
        how_many,
    }))
}

/// What the wizard made in its transaction: the series and the slots it lays out.
struct Made {
    series: Uuid,
    slots: Vec<(NaiveDateTime, Uuid)>,
}

/// Creates the series, its cadences and (when `confirm`) its slot videos inside `conn`'s
/// transaction. Words instead when the cadences give no dates or too many.
async fn make(
    conn: &mut PgConnection,
    input: &Input,
    plan: &Plan,
    confirm: bool,
) -> Result<Result<Made, String>, sqlx::Error> {
    let series = insert_series(
        &mut *conn,
        input.id("primary_channel_id"),
        &input.text("title"),
        &plan.description,
        input.id("time_zone_id"),
        input.local_time("starts_at"),
        input.local_time("ends_at"),
    )
    .await?;
    for (text, rule, template) in &plan.cadences {
        copy::add_cadence(&mut *conn, series, *template, text, rule).await?;
    }
    let from = copy::next_slot_from(&mut *conn, series).await?;
    let slots = match slots_to_add(&mut *conn, series, from, plan.how_many).await? {
        Ok(slots) => slots,
        Err(message) => return Ok(Err(message)),
    };
    if confirm {
        copy::add_slots(conn, series, &slots).await?;
    }
    Ok(Ok(Made { series, slots }))
}

/// Previews (no `confirm` in the form) or creates the series (with it). The preview makes
/// everything in a transaction it then rolls back, so it shows exactly what confirming makes.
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
                preview: Option<(Vec<PlannedCadence>, Vec<SlotRow>, String)>| {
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
        let (cadences, slots, series_zone) = match preview {
            Some((cadences, slots, series_zone)) => (cadences, Some(slots), series_zone),
            None => (Vec::new(), None, String::new()),
        };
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
            cadences,
            slots,
            series_zone,
            your_zone: zone.clone(),
            csrf_token: csrf_token.clone(),
        })
    };
    let input = match form::read(&mut conn, &zone, &FIELDS, &raw, &choices).await? {
        Ok(input) => input,
        Err(errors) => return draw(errors, None, None),
    };
    let plan = match plan(&mut conn, &input).await? {
        Ok(plan) => plan,
        Err(message) => return draw(FieldErrors::new(), Some(message), None),
    };
    drop(conn);
    let scope = Scope::Calendar(plan.calendar_id);
    let access = &signed_in.access;
    if !access.allows(Screen::Videos, Permission::Insert, scope)
        || !access.allows(SCREEN, Permission::View, scope)
    {
        return Err(AppError::Forbidden);
    }
    let confirm = raw.get("confirm").map(String::as_str) == Some("yes");
    let mut tx = write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        &csrf_token,
        Need::Screen(Screen::Series, Permission::Insert, scope),
    )
    .await?;
    let made = match make(&mut tx, &input, &plan, confirm).await {
        Ok(Ok(made)) => made,
        Ok(Err(message)) => return draw(FieldErrors::new(), Some(message), None),
        Err(err) => {
            return match write::refusal_message(&err, explain) {
                Some(message) => draw(FieldErrors::new(), Some(message), None),
                None => Err(err.into()),
            }
        }
    };
    if confirm {
        tx.commit().await?;
        return Ok(
            Redirect::to(&format!("{}/{}?notice=saved", Series::PATH, made.series)).into_response(),
        );
    }
    let rows = show_slots(&mut tx, made.series, &made.slots, &zone).await?;
    let cadences = cadence_rows(&mut tx, made.series)
        .await?
        .into_iter()
        .map(|c| PlannedCadence {
            rule: c.rule,
            template: c.template,
        })
        .collect();
    let series_zone = sqlx::query_scalar!(
        "SELECT code FROM time_zones WHERE pkid = $1",
        input.id("time_zone_id")
    )
    .fetch_one(&mut *tx)
    .await?;
    tx.rollback().await?;
    draw(
        FieldErrors::new(),
        None,
        Some((cadences, rows, series_zone)),
    )
}

// ===== A series' cadences and slots =====

/// A live cadence of a series, said in English, with the template its slots start from.
pub struct CadenceRow {
    pub pkid: Uuid,
    pub rule: String,
    pub typed: String,
    pub template: String,
}

/// The live cadences of series `series_id`, oldest first.
pub async fn cadence_rows(
    conn: &mut PgConnection,
    series_id: Uuid,
) -> Result<Vec<CadenceRow>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT c.pkid, c.rule_text, c.frequency, c.every, c.weekdays, c.places, c.month_days,
                  (extract(epoch FROM c.release_time) / 60)::int AS "minute!",
                  t.name AS template
             FROM cadences c JOIN video_templates t ON t.pkid = c.video_template_id
            WHERE c.series_id = $1 AND c.archived_at IS NULL
            ORDER BY c.created_at, c.pkid"#,
        series_id
    )
    .fetch_all(conn)
    .await?;
    let narrow = |v: Vec<i32>| v.into_iter().map(|n| n as i16).collect::<Vec<i16>>();
    Ok(rows
        .into_iter()
        .map(|r| {
            let rule = super::rule::Frequency::from_code(&r.frequency).map(|frequency| Rule {
                frequency,
                every: r.every,
                weekdays: narrow(r.weekdays),
                places: narrow(r.places),
                month_days: narrow(r.month_days),
                minute_of_day: r.minute,
            });
            CadenceRow {
                pkid: r.pkid,
                rule: rule.map_or_else(|| r.rule_text.clone(), |rule| rule.describe()),
                typed: r.rule_text,
                template: r.template,
            }
        })
        .collect())
}

/// The video templates a series' cadences can start from: those on its calendar.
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
    pub rule: String,
    pub video_template_id: Uuid,
}

/// Gives a series another cadence: Series modify, and Templates view to pick its template.
/// Existing slots stay where they are.
async fn add_cadence(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    Form(form): Form<CadenceForm>,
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
        Need::Screen(Screen::Series, Permission::Modify, scope),
    )
    .await?;
    let outcome = async {
        let rule = match Rule::parse(&form.rule) {
            Ok(rule) => rule,
            Err(message) => return Ok(Err(message)),
        };
        copy::add_cadence(&mut tx, id, form.video_template_id, &form.rule, &rule).await?;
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
pub struct CsrfForm {
    pub csrf_token: String,
}

/// Retires one of a series' cadences: Series modify. Slots already laid out stay.
async fn archive_cadence(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path((id, cadence)): Path<(Uuid, Uuid)>,
    Form(form): Form<CsrfForm>,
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
    let result = sqlx::query!(
        "UPDATE cadences SET archived_at = now()
          WHERE pkid = $1 AND series_id = $2 AND archived_at IS NULL",
        cadence,
        id
    )
    .execute(&mut *tx)
    .await;
    let result = match result {
        Ok(done) if done.rows_affected() == 1 => tx.commit().await.map(Ok),
        Ok(_) => Ok(Err("That cadence is already gone.".to_string())),
        Err(err) => Err(err),
    };
    done::<Series>(&state, &signed_in, &form.csrf_token, id, result).await
}

#[derive(Debug, Deserialize)]
pub struct SlotsForm {
    pub csrf_token: String,
    /// Empty: every slot up to the series' end.
    #[serde(default)]
    pub how_many: String,
}

/// Adds slots after a series' last episode, from its cadences, each from its cadence's
/// template: Videos insert and Templates view on its calendar.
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
        let how_many = match form.how_many.trim() {
            "" => None,
            text => match text.parse::<i32>() {
                Ok(n) if (1..=MAX_SLOTS).contains(&n) => Some(n),
                _ => return Ok(Err("Add from 1 to 500 slots.".to_string())),
            },
        };
        if cadence_rows(&mut tx, id).await?.is_empty() {
            return Ok(Err("Give the series a cadence first.".to_string()));
        }
        let has_end = sqlx::query_scalar!(
            r#"SELECT ends_at IS NOT NULL AS "has_end!" FROM series WHERE pkid = $1"#,
            id
        )
        .fetch_one(&mut *tx)
        .await?;
        if how_many.is_none() && !has_end {
            return Ok(Err(
                "Say how many slots to add, or give the series an end.".to_string()
            ));
        }
        let from = copy::next_slot_from(&mut tx, id).await?;
        let slots = match slots_to_add(&mut tx, id, from, how_many).await? {
            Ok(slots) => slots,
            Err(message) => return Ok(Err(message)),
        };
        copy::add_slots(&mut tx, id, &slots).await?;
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
/// series' clock ('2 days', '-1 week'): Videos modify. Each keeps its clock time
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
/// `by` (interval text, already checked), on the series' clock.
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

#[derive(Debug, Deserialize)]
pub struct MoveForm {
    pub csrf_token: String,
    /// The episode whose slot this one takes.
    pub target: Uuid,
}

#[derive(Debug, Deserialize)]
pub struct PickedMoveForm {
    pub csrf_token: String,
    pub video_id: Uuid,
    pub target: Uuid,
}

/// The Earlier and Later buttons beside an episode on its series page.
async fn move_to_slot_post(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    Form(form): Form<MoveForm>,
) -> Result<Response, AppError> {
    move_and_show(
        state,
        signed_in,
        session,
        meta,
        id,
        form.target,
        form.csrf_token,
    )
    .await
}

/// The series page's "Move an episode to another slot" form, both picked from lists.
async fn move_picked_post(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Form(form): Form<PickedMoveForm>,
) -> Result<Response, AppError> {
    move_and_show(
        state,
        signed_in,
        session,
        meta,
        form.video_id,
        form.target,
        form.csrf_token,
    )
    .await
}

/// Moves video `id` into the slot of `target` (see [`move_to_slot`]): Videos modify on the
/// video's calendar. Back to the series page either way.
async fn move_and_show(
    state: AppState,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    id: Uuid,
    target: Uuid,
    csrf_token: String,
) -> Result<Response, AppError> {
    let scope = crud::stored_scope::<Videos>(&state.pool, id).await?;
    let mut tx = write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        &csrf_token,
        Need::Screen(Screen::Videos, Permission::Modify, scope),
    )
    .await?;
    let series_id = sqlx::query_scalar!(
        "SELECT series_id FROM videos WHERE pkid = $1 AND archived_at IS NULL",
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;
    let renames = match move_to_slot(&mut tx, id, target).await {
        Ok(Ok(renames)) => renames,
        Ok(Err(message)) => {
            drop(tx);
            return done::<Series>(&state, &signed_in, &csrf_token, series_id, Ok(Err(message)))
                .await;
        }
        Err(err) => {
            return done::<Series>(&state, &signed_in, &csrf_token, series_id, Err(err)).await
        }
    };
    // The folders move on the NAS before the database commits, and go back if it doesn't.
    let root = match renames.is_empty() {
        true => None,
        false => crate::files::root(&mut tx).await?.map(|r| r.path),
    };
    if let Some(root) = &root {
        if let Err(message) = rename_on_nas(root, &renames).await {
            drop(tx);
            return done::<Series>(&state, &signed_in, &csrf_token, series_id, Ok(Err(message)))
                .await;
        }
    }
    let result = match tx.commit().await {
        Ok(()) => Ok(Ok(())),
        Err(err) => {
            if let Some(root) = &root {
                let back: Vec<(String, String)> =
                    renames.into_iter().map(|(from, to)| (to, from)).collect();
                let _ = rename_on_nas(root, &back).await;
            }
            Err(err)
        }
    };
    done::<Series>(&state, &signed_in, &csrf_token, series_id, result).await
}

/// Puts live video `video_id` into the slot of live video `target_id`, an episode of the same
/// series and format: its release clock time and its episode number. Every episode of that
/// format released between them steps one slot towards the gap it left, taking that slot's
/// time and number too, so the schedule and the numbering by release order stay as they were:
/// only which idea fills each slot changes. Episodes of other formats (a Friday short between
/// two Monday long forms) stay where they are. An episode that is already out (its release has
/// passed, or a channel has it published) never moves, so a move across one is refused.
///
/// A moved video whose folder sits in its old slot's folder ('E012/title') moves into the new
/// slot's folder ('E014/title'), and every saved path inside it follows
/// ([`crate::admin::settings::move_paths`]). Returns the folders to rename on the NAS
/// (from, to; below the file root), for [`rename_on_nas`] before the transaction commits, or
/// why the move can't happen.
pub async fn move_to_slot(
    conn: &mut PgConnection,
    video_id: Uuid,
    target_id: Uuid,
) -> Result<Result<Vec<(String, String)>, String>, sqlx::Error> {
    if video_id == target_id {
        return Ok(Ok(Vec::new()));
    }
    let pair = sqlx::query!(
        r#"SELECT v.series_id, v.format_id = t.format_id AS "same_format!",
                  least(v.release_local, t.release_local) AS "from!",
                  greatest(v.release_local, t.release_local) AS "to!"
             FROM videos v
             JOIN videos t ON t.series_id = v.series_id AND t.pkid = $2 AND t.archived_at IS NULL
            WHERE v.pkid = $1 AND v.archived_at IS NULL"#,
        video_id,
        target_id
    )
    .fetch_optional(&mut *conn)
    .await?;
    let Some(pair) = pair else {
        return Ok(Err("Pick another episode of the same series.".to_string()));
    };
    if !pair.same_format {
        return Ok(Err(
            "An episode can only take the slot of one in the same format.".to_string(),
        ));
    }
    // The episodes of that format from one slot to the other, in release order, locked so two
    // moves at once can't both use the same slot.
    let rows = sqlx::query!(
        r#"SELECT v.pkid, v.release_local, v.episode_number,
                  coalesce('#' || v.episode_number || ' ', '') || v.working_title AS "label!",
                  (local_to_utc(v.release_local, tz.code) <= now()
                   OR EXISTS (SELECT 1 FROM publications p
                               WHERE p.video_id = v.pkid AND p.archived_at IS NULL
                                 AND p.published_at IS NOT NULL)) AS "out!"
             FROM videos v
             JOIN series s      ON s.pkid = v.series_id
             JOIN time_zones tz ON tz.pkid = s.time_zone_id
             JOIN videos this   ON this.pkid = $1
            WHERE v.series_id = $2 AND v.archived_at IS NULL AND v.format_id = this.format_id
              AND v.release_local BETWEEN $3 AND $4
            ORDER BY v.release_local, v.episode_number NULLS LAST, v.pkid
              FOR UPDATE OF v"#,
        video_id,
        pair.series_id,
        pair.from,
        pair.to
    )
    .fetch_all(&mut *conn)
    .await?;
    let (Some(from), Some(to)) = (
        rows.iter().position(|r| r.pkid == video_id),
        rows.iter().position(|r| r.pkid == target_id),
    ) else {
        return Ok(Err("Pick another episode of the same series.".to_string()));
    };
    let (lo, hi) = (from.min(to), from.max(to));
    let span = &rows[lo..=hi];
    if let Some(out) = span.iter().find(|r| r.out) {
        return Ok(Err(format!(
            "{} is already out, so the episodes around it can't trade slots across it.",
            out.label
        )));
    }
    let slots: Vec<(NaiveDateTime, Option<i32>)> = span
        .iter()
        .map(|r| (r.release_local, r.episode_number))
        .collect();
    let mut order: Vec<Uuid> = span.iter().map(|r| r.pkid).collect();
    let moving = order.remove(from - lo);
    order.insert(to - lo, moving);
    let mut ids = Vec::new();
    let mut at = Vec::new();
    let mut numbers = Vec::new();
    let mut renumbered = Vec::new();
    for (id, (slot_at, slot_number)) in order.into_iter().zip(slots) {
        let Some(was) = span.iter().find(|r| r.pkid == id) else {
            continue;
        };
        if was.release_local == slot_at && was.episode_number == slot_number {
            continue;
        }
        renumbered.push((id, was.episode_number, was.release_local));
        ids.push(id);
        at.push(slot_at);
        numbers.push(slot_number);
    }
    // The numbers trade places, and "no two episode 5s in a series" is checked row by row, so
    // they are cleared first.
    sqlx::query!(
        "UPDATE videos SET episode_number = NULL WHERE pkid = ANY($1)",
        &ids
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "UPDATE videos v SET release_local = x.at, episode_number = x.n
           FROM unnest($1::uuid[], $2::timestamp[], $3::int[]) AS x(id, at, n)
          WHERE v.pkid = x.id",
        &ids,
        &at,
        &numbers as &[Option<i32>]
    )
    .execute(&mut *conn)
    .await?;
    Ok(Ok(refolder(conn, &renumbered).await?))
}

/// After a move, gives each video of `renumbered` (with its old episode number and release)
/// whose folder sits in the slot folder for its old slot ('weekly/E012/hope') the same folder
/// in its new slot's ('weekly/E014/hope'), and moves every saved path inside it along. A folder
/// saved before slot folders ('weekly/E012_hope') goes into the new slot folder the same way
/// ('weekly/E014/hope'). A folder named some other way (typed in by hand) stays. Returns the
/// folders that moved, (from, to), in order.
async fn refolder(
    conn: &mut PgConnection,
    renumbered: &[(Uuid, Option<i32>, NaiveDateTime)],
) -> Result<Vec<(String, String)>, sqlx::Error> {
    let ids: Vec<Uuid> = renumbered.iter().map(|r| r.0).collect();
    let old: Vec<Option<i32>> = renumbered.iter().map(|r| r.1).collect();
    let was: Vec<NaiveDateTime> = renumbered.iter().map(|r| r.2).collect();
    let renames = sqlx::query!(
        r#"SELECT v.folder_path AS "from!",
                  CASE WHEN regexp_replace(v.folder_path, '/[^/]+$', '') ~ ('/' || o.slot || '$')
                       THEN regexp_replace(v.folder_path, '[^/]+/[^/]+$', '')
                            || n.slot || '/' || regexp_replace(v.folder_path, '^.*/', '')
                       ELSE regexp_replace(v.folder_path, '[^/]+$', '') || n.slot || '/'
                            || substr(regexp_replace(v.folder_path, '^.*/', ''), length(o.slot) + 2)
                  END AS "to!"
             FROM videos v
             JOIN unnest($1::uuid[], $2::int[], $3::timestamp[]) AS x(id, old, was) ON x.id = v.pkid
            CROSS JOIN LATERAL (SELECT episode_slot_folder(x.old, x.was) AS slot) o
            CROSS JOIN LATERAL (SELECT episode_slot_folder(v.episode_number, v.release_local) AS slot) n
            WHERE v.folder_path ~ '/'
              AND (regexp_replace(v.folder_path, '/[^/]+$', '') ~ ('/' || o.slot || '$')
                   OR starts_with(regexp_replace(v.folder_path, '^.*/', ''), o.slot || '_'))
              AND o.slot <> n.slot
            ORDER BY x.id"#,
        &ids,
        &old as &[Option<i32>],
        &was
    )
    .fetch_all(&mut *conn)
    .await?;
    let renames: Vec<(String, String)> = renames
        .into_iter()
        .filter(|r| r.from != r.to)
        .map(|r| (r.from, r.to))
        .collect();
    // Two videos trading slots: park each under a name nothing has, then give the real one.
    let parked: Vec<String> = renames
        .iter()
        .map(|(from, _)| format!("{from}.moving-{}", Uuid::new_v4().simple()))
        .collect();
    for ((from, _), park) in renames.iter().zip(&parked) {
        crate::admin::settings::move_paths(&mut *conn, from, park).await?;
    }
    for ((_, to), park) in renames.iter().zip(&parked) {
        crate::admin::settings::move_paths(&mut *conn, park, to).await?;
    }
    Ok(renames)
}

/// Moves the folders `renames` (from, to; below the file root `root`) on the NAS, through
/// parked names so two folders can trade, making the new slot folder when it isn't there. The
/// old slot folder stays, even when empty. A folder that isn't there yet has nothing to move. A
/// folder whose new place is already taken on the NAS, or that holds a Kdenlive project saving
/// paths into it in full (an older starter project, which a move would break), stops the whole
/// move: every folder already moved goes back and the reason is returned.
pub async fn rename_on_nas(root: &str, renames: &[(String, String)]) -> Result<(), String> {
    use std::path::Path;
    let root = Path::new(root);
    let mut todo = Vec::new();
    for (from, to) in renames {
        let (old, new) = (root.join(from), root.join(to));
        if !tokio::fs::try_exists(&old).await.unwrap_or(false) {
            continue;
        }
        if tokio::fs::try_exists(&new).await.unwrap_or(true) {
            return Err(format!(
                "The NAS already has a folder {to}, so {from} can't take that name. Nothing moved."
            ));
        }
        if let Some(project) = full_paths_inside(&old).await {
            return Err(format!(
                "{project} saves its files with full paths into {from}, so renaming the folder \
                 would break it. Remake the starter project (new ones keep relative paths), then \
                 move the episode. Nothing moved."
            ));
        }
        todo.push((old, new));
    }
    let mut parked = Vec::new();
    for (old, _) in &todo {
        let park = std::path::PathBuf::from(format!(
            "{}.moving-{}",
            old.display(),
            Uuid::new_v4().simple()
        ));
        if let Err(err) = tokio::fs::rename(old, &park).await {
            undo(&parked).await;
            return Err(format!(
                "The NAS refused to rename {}: {err}. Nothing moved.",
                old.display()
            ));
        }
        parked.push((old.clone(), park));
    }
    let mut done: Vec<(std::path::PathBuf, std::path::PathBuf)> = Vec::new();
    for ((old, new), (_, park)) in todo.iter().zip(&parked) {
        // The new slot folder is made when the first video moves into it; an emptied one stays.
        let moved = match new.parent() {
            Some(slot) => match tokio::fs::create_dir_all(slot).await {
                Ok(()) => tokio::fs::rename(park, new).await,
                Err(err) => Err(err),
            },
            None => tokio::fs::rename(park, new).await,
        };
        if let Err(err) = moved {
            for (new, park) in &done {
                let _ = tokio::fs::rename(new, park).await;
            }
            undo(&parked).await;
            return Err(format!(
                "The NAS refused to rename {}: {err}. Nothing moved.",
                old.display()
            ));
        }
        done.push((new.clone(), park.clone()));
    }
    Ok(())
}

/// Puts parked folders (original, parked) back.
async fn undo(parked: &[(std::path::PathBuf, std::path::PathBuf)]) {
    for (old, park) in parked {
        let _ = tokio::fs::rename(park, old).await;
    }
}

/// The first Kdenlive project in `folder` or one level down that names `folder` by its full
/// path, so it would break if the folder were renamed.
async fn full_paths_inside(folder: &std::path::Path) -> Option<String> {
    let full = folder.to_string_lossy().to_string();
    let canonical = tokio::fs::canonicalize(folder)
        .await
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| full.clone());
    let mut dirs = vec![folder.to_path_buf()];
    let mut depth = 0;
    while depth < 2 && !dirs.is_empty() {
        let mut next = Vec::new();
        for dir in dirs {
            let Ok(mut entries) = tokio::fs::read_dir(&dir).await else {
                continue;
            };
            while let Ok(Some(entry)) = entries.next_entry().await {
                let path = entry.path();
                let Ok(kind) = entry.file_type().await else {
                    continue;
                };
                if kind.is_dir() {
                    next.push(path);
                } else if path.extension().is_some_and(|e| e == "kdenlive") {
                    let Ok(text) = tokio::fs::read_to_string(&path).await else {
                        continue;
                    };
                    if text.contains(&format!("{full}/")) || text.contains(&format!("{canonical}/"))
                    {
                        return Some(entry.file_name().to_string_lossy().to_string());
                    }
                }
            }
        }
        dirs = next;
        depth += 1;
    }
    None
}
