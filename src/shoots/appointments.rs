//! Appointments: things at a fixed time under a video (a shoot, a studio slot, an interview).
//! They don't move with the release, but each still has a T-minus: it must be over by the
//! video's finish minus `needed_before`, and the problems report flags one that ends later.
//! Its page lists who and what it books, the talent on it and what the shoot needs, and books
//! a whole crew in one click.

use std::collections::HashMap;

use askama::Template;
use axum::{
    extract::{Path, State},
    response::Response,
    routing::post,
    Form, Router,
};
use serde::Deserialize;
use sqlx::{PgConnection, Postgres, QueryBuilder};
use tower_sessions::Session;
use uuid::Uuid;

use super::{appointment_scope, company};
use crate::{
    access::{Access, Permission, Scope, Screen},
    admin::{INPUT_TIME, SHOW_TIME},
    audit::RequestMeta,
    auth::SignedIn,
    crud::{
        self,
        form::{Adder, Choice, Field, FieldKind, FormView, Input},
        list::{Column, Kind, ListDef},
        write::{self, Need},
        ListResource, PageContext, Record, Resource,
    },
    error::{render, AppError},
    folders::{self, Owner},
    planning::{can_add, can_open, choice, video_choices, video_scope, viewable},
    AppState,
};

pub struct Appointments;

const SCREEN: Screen = Screen::Appointments;

pub fn routes() -> Router<AppState> {
    Router::new().route(
        &format!("{}/{{id}}/book-crew", Appointments::PATH),
        post(book_crew),
    )
}

/// When the appointment must be over: the video's finish minus its T-minus, on the primary
/// channel's clock.
const NEEDED_BY_SQL: &str = "local_to_utc(v.finish_local - a.needed_before, v.zone)";

static COLUMNS: [Column; 10] = [
    Column {
        key: "calendar",
        label: "Calendar",
        sql: "c.name",
        kind: Kind::Text,
        shown: false,
    },
    Column {
        key: "video",
        label: "Video",
        sql: "v.working_title",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "name",
        label: "Appointment",
        sql: "a.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "starts_at",
        label: "Starts",
        sql: "a.starts_at",
        kind: Kind::Time,
        shown: true,
    },
    Column {
        key: "ends_at",
        label: "Ends",
        sql: "a.ends_at",
        kind: Kind::Time,
        shown: true,
    },
    Column {
        key: "location",
        label: "Location",
        sql: "a.location",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "needed_by",
        label: "Must end by",
        sql: NEEDED_BY_SQL,
        kind: Kind::Time,
        shown: true,
    },
    Column {
        key: "too_late",
        label: "Ends too late",
        sql: "a.ends_at > local_to_utc(v.finish_local - a.needed_before, v.zone)",
        kind: Kind::Bool,
        shown: true,
    },
    Column {
        key: "people",
        label: "People",
        sql: "(SELECT count(*) FROM appointment_people p
                WHERE p.appointment_id = a.pkid AND p.archived_at IS NULL)",
        kind: Kind::Int,
        shown: false,
    },
    Column {
        key: "done_at",
        label: "Done",
        sql: "a.done_at",
        kind: Kind::Time,
        shown: false,
    },
];

static DEF: ListDef = ListDef {
    code: "appointments",
    title: "Appointments",
    from: "appointments a
           JOIN planned_videos v ON v.pkid = a.video_id
           JOIN series s ON s.pkid = v.series_id
           JOIN calendars c ON c.pkid = a.calendar_id",
    id: "a.pkid",
    live: Some(
        "a.archived_at IS NULL AND v.archived_at IS NULL AND s.archived_at IS NULL
         AND c.archived_at IS NULL",
    ),
    columns: &COLUMNS,
    sort: &[("starts_at", false)],
};

static FIELDS: [Field; 10] = [
    Field {
        name: "video_id",
        label: "Video",
        kind: FieldKind::Choice,
        required: true,
        help: "",
    },
    Field {
        name: "name",
        label: "Name",
        kind: FieldKind::Text(200),
        required: true,
        help: "Such as Shoot with guest, or Studio B.",
    },
    Field {
        name: "starts_at",
        label: "Starts",
        kind: FieldKind::Time,
        required: true,
        help: "Your time.",
    },
    Field {
        name: "ends_at",
        label: "Ends",
        kind: FieldKind::Time,
        required: true,
        help: "Your time.",
    },
    Field {
        name: "location",
        label: "Location (optional)",
        kind: FieldKind::Text(500),
        required: false,
        help: "Where it happens. Rooms the company owns are booked below, once it is saved.",
    },
    Field {
        name: "location_id",
        label: "Place that needs a release (optional)",
        kind: FieldKind::Choice,
        required: false,
        help: "A place the company doesn't own, from the Locations list. Every video that \
               shoots here or uses its footage then needs the place's signed release, unless \
               the place is marked No release needed.",
    },
    Field {
        name: "needed_before",
        label: "Must end before the finish by",
        kind: FieldKind::Duration,
        required: true,
        help: "Such as 10 days, so editing has time. 0 is by the finish itself.",
    },
    Field {
        name: "notes",
        label: "Notes",
        kind: FieldKind::Markdown,
        required: false,
        help: "Markdown: the plan, call times, parking. Checklists welcome.",
    },
    Field {
        name: "done_at",
        label: "Done (optional)",
        kind: FieldKind::Time,
        required: false,
        help: "When it actually wrapped.",
    },
    folders::FIELD,
];

impl ListResource for Appointments {
    const PATH: &'static str = "/appointments";
    const DEF: &'static ListDef = &DEF;

    fn can_view(access: &Access) -> bool {
        can_open(access, SCREEN)
    }

    fn can_insert(access: &Access) -> bool {
        can_add(access, SCREEN)
    }

    fn restrict(access: &Access, qb: &mut QueryBuilder<Postgres>) {
        viewable(access, SCREEN).restrict("a.calendar_id", qb);
    }
}

/// One person, room or talent on the appointment's page.
struct Booked {
    pkid: Uuid,
    name: String,
    /// The talent's part, or for a talent row its release status.
    note: String,
}

/// One need on the appointment's page.
struct NeedRow {
    pkid: Uuid,
    name: String,
    need_type: String,
    stage: String,
    due: String,
}

#[derive(Template)]
#[template(path = "shoots/appointment.html")]
struct AppointmentPage {
    title: String,
    path: &'static str,
    id: Uuid,
    form: FormView,
    has_diagram: bool,
    notice: Option<&'static str>,
    csrf_token: String,
    video_id: Uuid,
    video: String,
    calendar: String,
    when: String,
    location: String,
    needed_by: String,
    too_late: bool,
    your_zone: String,
    people: Vec<Booked>,
    rooms: Vec<Booked>,
    talent: Vec<Booked>,
    /// None when the person can't see the calendar's shoot needs.
    needs: Option<Vec<NeedRow>>,
    packages: Option<Vec<Booked>>,
    crews: Vec<Choice>,
    can_book: bool,
    can_archive: bool,
    /// May send footage to the shoot's folder (Modify on Appointments).
    can_upload: bool,
    /// Its folder on the NAS (the shoot's footage), with the path to copy.
    folder: Option<folders::View>,
    /// Release forms to print, filled in from the shoot; None when the person can't make them.
    talent_forms: Option<Vec<FormOffer>>,
    location_form: Option<LocationOffer>,
    /// What a form printed here covers, as first shown in the box.
    talent_covers: String,
    location_covers: String,
    can_print_blank_talent: bool,
    can_print_blank_location: bool,
}

/// A person booked on the shoot, to print a release form for.
struct FormOffer {
    talent_id: Uuid,
    name: String,
}

/// The shoot's saved place, to print a location release for.
struct LocationOffer {
    location_id: Uuid,
    name: String,
    /// Who signed its last release, to start the box with.
    last_holder: String,
}

impl Resource for Appointments {
    const NOUN: &'static str = "appointment";
    const FIELDS: &'static [Field] = &FIELDS;
    const ADDERS: &'static [Adder] = &[crate::shoots::company::ADD_LOCATION];

    fn need(permission: Permission, scope: Scope) -> Need {
        Need::Screen(SCREEN, permission, scope)
    }

    async fn scope(conn: &mut PgConnection, id: Uuid) -> Result<Option<Scope>, sqlx::Error> {
        appointment_scope(conn, Some(id)).await
    }

    async fn insert_scope(
        conn: &mut PgConnection,
        input: &Input,
    ) -> Result<Option<Scope>, sqlx::Error> {
        video_scope(conn, input.id("video_id")).await
    }

    async fn choices(
        conn: &mut PgConnection,
        access: &Access,
    ) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
        Ok(HashMap::from([
            (
                "video_id",
                video_choices(&mut *conn, &viewable(access, SCREEN)).await?,
            ),
            ("location_id", super::company::location_choices(conn).await?),
        ]))
    }

    async fn new_values(
        _conn: &mut PgConnection,
        _signed_in: &SignedIn,
    ) -> Result<HashMap<String, String>, sqlx::Error> {
        Ok(HashMap::from([("needed_before".into(), "0".into())]))
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT name, video_id::text AS "video_id!",
                      to_char(starts_at AT TIME ZONE $2, $3) AS "starts_at!",
                      to_char(ends_at AT TIME ZONE $2, $3) AS "ends_at!",
                      coalesce(location, '') AS "location!", needed_before::text AS "needed_before!",
                      coalesce(location_id::text, '') AS "location_id!",
                      notes, coalesce(to_char(done_at AT TIME ZONE $2, $3), '') AS "done_at!",
                      coalesce(folder_path, '') AS "folder_path!"
                 FROM appointments WHERE pkid = $1 AND archived_at IS NULL"#,
            id,
            zone,
            INPUT_TIME
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.name.clone(),
            values: HashMap::from([
                ("video_id".into(), r.video_id),
                ("name".into(), r.name),
                ("starts_at".into(), r.starts_at),
                ("ends_at".into(), r.ends_at),
                ("location".into(), r.location),
                ("location_id".into(), r.location_id),
                ("needed_before".into(), r.needed_before),
                ("notes".into(), r.notes),
                ("done_at".into(), r.done_at),
                ("folder_path".into(), r.folder_path),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        let folder = folders::typed(&mut *conn, input).await?;
        let id = sqlx::query_scalar!(
            "INSERT INTO appointments (calendar_id, video_id, name, starts_at, ends_at, location,
                                       needed_before, notes, done_at, location_id)
             SELECT v.calendar_id, v.pkid, $2, $3, $4, $5, $6::text::interval, $7, $8, $9
               FROM videos v WHERE v.pkid = $1
             RETURNING pkid",
            input.id("video_id"),
            input.text("name"),
            input.time("starts_at"),
            input.time("ends_at"),
            input.opt_text("location"),
            input.text("needed_before"),
            input.text("notes"),
            input.time("done_at"),
            input.id("location_id"),
        )
        .fetch_one(&mut *conn)
        .await?;
        folders::save(conn, Owner::Appointment, id, folder).await?;
        Ok(id)
    }

    /// The calendar never changes here, so the database refuses a video on another calendar.
    /// Moving the time moves every booking and need with it, and is refused if that would
    /// double-book anyone or anything, or leave a need due after the shoot ends.
    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        let folder = folders::typed(&mut *conn, input).await?;
        sqlx::query!(
            "UPDATE appointments
                SET video_id = $2, name = $3, starts_at = $4, ends_at = $5, location = $6,
                    needed_before = $7::text::interval, notes = $8, done_at = $9,
                    location_id = $10
              WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.id("video_id"),
            input.text("name"),
            input.time("starts_at"),
            input.time("ends_at"),
            input.opt_text("location"),
            input.text("needed_before"),
            input.text("notes"),
            input.time("done_at"),
            input.id("location_id"),
        )
        .execute(&mut *conn)
        .await?;
        folders::save(conn, Owner::Appointment, id, folder).await
    }

    /// Frees everyone and every room on it; its needs and talent drop out of the plan.
    async fn archive(conn: &mut PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
        let done = sqlx::query!(
            "UPDATE appointments SET archived_at = now() WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .execute(conn)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    fn explain(constraint: &str) -> Option<&'static str> {
        explain(constraint)
    }

    async fn text(
        conn: &mut PgConnection,
        id: Uuid,
        field: &str,
    ) -> Result<Option<String>, sqlx::Error> {
        if field != "notes" {
            return Ok(None);
        }
        sqlx::query_scalar!(
            "SELECT notes FROM appointments WHERE pkid = $1 AND archived_at IS NULL FOR UPDATE",
            id
        )
        .fetch_optional(conn)
        .await
    }

    async fn set_text(
        conn: &mut PgConnection,
        id: Uuid,
        field: &str,
        text: &str,
    ) -> Result<(), sqlx::Error> {
        if field == "notes" {
            sqlx::query!(
                "UPDATE appointments SET notes = $2 WHERE pkid = $1",
                id,
                text
            )
            .execute(conn)
            .await?;
        }
        Ok(())
    }

    async fn page(ctx: PageContext<'_>) -> Result<Response, AppError> {
        let mut conn = ctx.pool.acquire().await?;
        let zone = ctx.signed_in.user.time_zone.as_str();
        let a = sqlx::query!(
            r#"SELECT a.video_id, v.working_title AS "working_title!", c.name AS calendar,
                      a.name, to_char(a.starts_at AT TIME ZONE $2, $4) AS "day!",
                      a.location_id, l.name AS "place?",
                      coalesce(l.needs_no_release, FALSE) AS "no_release!",
                      (SELECT r.holder FROM location_releases r
                        WHERE r.location_id = l.pkid AND r.archived_at IS NULL
                        ORDER BY r.signed_at DESC LIMIT 1) AS "last_holder?",
                      to_char(a.starts_at AT TIME ZONE $2, $3) || ' to '
                        || to_char(a.ends_at AT TIME ZONE $2, $3) AS "when!",
                      coalesce(a.location, '') AS "location!",
                      to_char(local_to_utc(v.finish_local - a.needed_before, v.zone) AT TIME ZONE $2, $3)
                        AS "needed_by!",
                      a.ends_at > local_to_utc(v.finish_local - a.needed_before, v.zone) AS "too_late!"
                 FROM appointments a
                 JOIN planned_videos v ON v.pkid = a.video_id
                 JOIN calendars c ON c.pkid = a.calendar_id
                 LEFT JOIN locations l ON l.pkid = a.location_id AND l.archived_at IS NULL
                WHERE a.pkid = $1"#,
            ctx.id,
            zone,
            SHOW_TIME,
            crate::release_forms::FORM_DATE
        )
        .fetch_one(&mut *conn)
        .await?;
        let people = sqlx::query!(
            "SELECT p.pkid, u.display_name FROM appointment_people p
               JOIN users u ON u.pkid = p.user_id
              WHERE p.appointment_id = $1 AND p.archived_at IS NULL
              ORDER BY lower(u.display_name)",
            ctx.id
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|r| Booked {
            pkid: r.pkid,
            name: r.display_name,
            note: String::new(),
        })
        .collect();
        let rooms = sqlx::query!(
            "SELECT b.pkid, r.name FROM appointment_resources b
               JOIN resources r ON r.pkid = b.resource_id
              WHERE b.appointment_id = $1 AND b.archived_at IS NULL
              ORDER BY lower(r.name)",
            ctx.id
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|r| Booked {
            pkid: r.pkid,
            name: r.name,
            note: String::new(),
        })
        .collect();
        let access = &ctx.signed_in.access;
        let sees_releases = access.allows(Screen::Releases, Permission::View, ctx.scope);
        let talent_rows = sqlx::query!(
            r#"SELECT b.pkid, t.pkid AS talent_id, t.name AS talent_name,
                      t.name || coalesce(' (' || b.part || ')', '') AS "name!",
                      r.status AS "status?"
                 FROM appointment_talent b
                 JOIN talent t ON t.pkid = b.talent_id
                 LEFT JOIN talent_release_status r ON r.talent_id = b.talent_id
                WHERE b.appointment_id = $1 AND b.archived_at IS NULL
                ORDER BY lower(t.name)"#,
            ctx.id
        )
        .fetch_all(&mut *conn)
        .await?;
        let can_print_talent = company(access, Screen::Talent, Permission::Insert);
        let talent_forms = can_print_talent.then(|| {
            talent_rows
                .iter()
                .map(|r| FormOffer {
                    talent_id: r.talent_id,
                    name: r.talent_name.clone(),
                })
                .collect()
        });
        let talent = talent_rows
            .into_iter()
            .map(|r| Booked {
                pkid: r.pkid,
                name: r.name,
                note: if sees_releases {
                    match r.status.as_deref() {
                        Some("ok") => "Release in hand",
                        Some("expired") => "Release expired",
                        _ => "No signed release yet",
                    }
                    .to_string()
                } else {
                    String::new()
                },
            })
            .collect();
        let needs = if access.allows(Screen::ShootNeeds, Permission::View, ctx.scope) {
            Some(
                sqlx::query!(
                    r#"SELECT n.pkid, n.name, st.label AS need_type,
                              coalesce(su.label, ws.label) AS "stage!",
                              to_char(t.due_at AT TIME ZONE $2, $3) AS "due!"
                         FROM shoot_needs n
                         JOIN shoot_need_times t ON t.need_id = n.pkid
                         JOIN workflow_subtypes st ON st.kind = n.workflow_kind
                                                  AND st.code = n.workflow_subtype
                         JOIN workflow_state_usage su ON su.workflow_id = n.workflow_id
                                                     AND su.state_id = n.state_id
                         JOIN workflow_states ws ON ws.pkid = n.state_id
                        WHERE n.appointment_id = $1 AND n.archived_at IS NULL
                        ORDER BY t.due_at, lower(n.name)"#,
                    ctx.id,
                    zone,
                    SHOW_TIME
                )
                .fetch_all(&mut *conn)
                .await?
                .into_iter()
                .map(|r| NeedRow {
                    pkid: r.pkid,
                    name: r.name,
                    need_type: r.need_type,
                    stage: r.stage,
                    due: r.due,
                })
                .collect(),
            )
        } else {
            None
        };
        let packages = if access.allows(Screen::Packages, Permission::View, ctx.scope) {
            Some(
                sqlx::query!(
                    r#"SELECT p.pkid, p.name,
                              (SELECT count(*) FROM package_items pi
                                WHERE pi.package_id = p.pkid AND pi.archived_at IS NULL) AS "pieces!"
                         FROM packages p
                        WHERE p.appointment_id = $1 AND p.archived_at IS NULL
                        ORDER BY lower(p.name)"#,
                    ctx.id
                )
                .fetch_all(&mut *conn)
                .await?
                .into_iter()
                .map(|p| Booked {
                    pkid: p.pkid,
                    name: p.name,
                    note: format!("{} pieces", p.pieces),
                })
                .collect(),
            )
        } else {
            None
        };
        let crews = sqlx::query!(
            "SELECT pkid, name FROM crews WHERE archived_at IS NULL ORDER BY lower(name)"
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|c| choice(c.pkid, c.name))
        .collect();
        let folder_path = sqlx::query_scalar!(
            "SELECT folder_path FROM appointments WHERE pkid = $1",
            ctx.id
        )
        .fetch_one(&mut *conn)
        .await?;
        let folder = folders::view(&mut conn, folder_path).await?;
        let location_form = match (a.location_id, a.place) {
            (Some(location_id), Some(name))
                if !a.no_release && company(access, Screen::Locations, Permission::Insert) =>
            {
                Some(LocationOffer {
                    location_id,
                    name,
                    last_holder: a.last_holder.unwrap_or_default(),
                })
            }
            _ => None,
        };
        let shoot = format!(
            "the shoot \"{}\" on {}, for the video \"{}\" ({})",
            a.name, a.day, a.working_title, a.calendar
        );
        let talent_covers = format!(
            "Recordings made of me during {shoot}, and any production the Producer makes from \
             them."
        );
        let location_covers = format!(
            "Filming at the property for {shoot}, and any production the Producer makes from \
             those recordings."
        );
        render(AppointmentPage {
            title: ctx.record.title,
            path: Self::PATH,
            id: ctx.id,
            has_diagram: ctx.form.has_diagram(),
            form: ctx.form,
            notice: ctx.notice,
            csrf_token: ctx.csrf_token.to_string(),
            video_id: a.video_id,
            video: a.working_title.clone(),
            calendar: a.calendar.clone(),
            when: a.when,
            location: a.location,
            needed_by: a.needed_by,
            too_late: a.too_late,
            your_zone: zone.to_string(),
            people,
            rooms,
            talent,
            needs,
            packages,
            crews,
            folder,
            can_book: write::allowed(access, Need::Screen(SCREEN, Permission::Insert, ctx.scope)),
            can_archive: write::allowed(
                access,
                Need::Screen(SCREEN, Permission::Delete, ctx.scope),
            ),
            can_upload: write::allowed(access, Need::Screen(SCREEN, Permission::Modify, ctx.scope)),
            talent_forms,
            location_form,
            talent_covers,
            location_covers,
            can_print_blank_talent: company(access, Screen::Talent, Permission::View),
            can_print_blank_location: company(access, Screen::Locations, Permission::View),
        })
    }
}

/// The words for the rules an appointment, or anything booked on one, can break.
pub fn explain(constraint: &str) -> Option<&'static str> {
    Some(match constraint {
        c if folders::is_folder_constraint(c) => folders::REFUSED,
        "appointments_ends_after_start" => "An appointment ends after it starts.",
        "appointments_done_after_start" => "It can only be done once it has started.",
        "appointments_needed_before_ok" => "Must end before the finish by 0 or more.",
        "appointments_location_ok" => "Leave the location empty or fill it in.",
        "appointments_video_on_calendar" => {
            "An appointment can only move to a video on its own calendar."
        }
        "appointment_people_no_double_booking" => {
            "Someone is already booked somewhere else for some of that time."
        }
        "appointment_people_inside_employment" => {
            "Someone booked on it doesn't work here for all of that time."
        }
        "appointment_people_once" => "That person is already booked on it.",
        "appointment_resources_no_double_booking" => {
            "That room is already booked for some of that time."
        }
        "appointment_resources_once" => "That room is already booked on it.",
        "shoot_needs_due_during_shoot" => {
            "A shoot need must be due during the shoot: its offset from the start is 0 or more \
             and shorter than the shoot."
        }
        _ => return None,
    })
}

#[derive(Debug, Deserialize)]
pub struct CrewForm {
    pub csrf_token: String,
    pub crew_id: Uuid,
}

/// Books everyone on the crew when the appointment starts, skipping only people already on it.
/// The exclusion constraint refuses the whole booking if any of them is busy then.
async fn book_crew(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    Form(form): Form<CrewForm>,
) -> Result<Response, AppError> {
    let scope = crud::stored_scope::<Appointments>(&state.pool, id).await?;
    let mut tx = write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        &form.csrf_token,
        Appointments::need(Permission::Insert, scope),
    )
    .await?;
    let result = async {
        sqlx::query!(
            "INSERT INTO appointment_people (calendar_id, appointment_id, user_id, period,
                                             appointment_live, employment)
             SELECT a.calendar_id, a.pkid, u.pkid, a.period, a.is_live, u.employment
               FROM appointments a
               JOIN crews cr ON cr.pkid = $2 AND cr.archived_at IS NULL
               JOIN crew_members cm ON cm.crew_id = cr.pkid
                                   AND tstzrange(cm.starts_at, cm.ends_at, '[)') @> a.starts_at
               JOIN users u ON u.pkid = cm.user_id
              WHERE a.pkid = $1 AND a.archived_at IS NULL
                AND NOT EXISTS (SELECT 1 FROM appointment_people p
                                 WHERE p.appointment_id = a.pkid AND p.user_id = u.pkid
                                   AND p.archived_at IS NULL)",
            id,
            form.crew_id
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await
    }
    .await;
    crud::after_action::<Appointments>(
        &state.pool,
        &signed_in,
        &form.csrf_token,
        id,
        result,
        explain,
    )
    .await
}
