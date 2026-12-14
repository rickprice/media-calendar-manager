//! What an appointment books: people (users, one by one or a crew at once), rooms and studios,
//! and talent with the part each plays. All three are on the Appointments screen, on the
//! appointment's calendar. Each booking of a person or room copies the appointment's time, so
//! the database refuses anyone or anything in two places at once.

use std::collections::HashMap;

use askama::Template;
use axum::response::Response;
use sqlx::{PgConnection, Postgres, QueryBuilder};
use uuid::Uuid;

use super::{appointment_choices, appointment_scope, company, people_choices};
use crate::{
    access::{Access, Permission, Scope, Screen},
    admin::{INPUT_TIME, SHOW_TIME},
    crud::{
        form::{Adder, Choice, Field, FieldKind, FormView, Input},
        list::{Column, Kind, ListDef},
        write::{self, Need},
        ListResource, PageContext, Record, Resource,
    },
    error::{render, AppError},
    planning::{can_add, can_open, choice, viewable},
};

const SCREEN: Screen = Screen::Appointments;

/// The list columns every kind of booking starts with.
macro_rules! appointment_columns {
    () => {
        [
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
                key: "appointment",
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
        ]
    };
}

/// Where a live booking lives: its live appointment's calendar.
async fn booking_scope(
    conn: &mut PgConnection,
    appointment: Option<Uuid>,
) -> Result<Option<Scope>, sqlx::Error> {
    appointment_scope(conn, appointment).await
}

// ===== People =====

pub struct AppointmentPeople;

static PEOPLE_COLUMNS: [Column; 6] = {
    let [cal, video, appt, starts, ends] = appointment_columns!();
    [
        cal,
        video,
        appt,
        Column {
            key: "person",
            label: "Person",
            sql: "u.display_name",
            kind: Kind::Text,
            shown: true,
        },
        starts,
        ends,
    ]
};

static PEOPLE_DEF: ListDef = ListDef {
    code: "appointment_people",
    title: "People booked",
    from: "appointment_people p
           JOIN appointments a ON a.pkid = p.appointment_id
           JOIN users u ON u.pkid = p.user_id
           JOIN videos v ON v.pkid = a.video_id
           JOIN series s ON s.pkid = v.series_id
           JOIN calendars c ON c.pkid = p.calendar_id",
    id: "p.pkid",
    live: Some(
        "p.archived_at IS NULL AND a.archived_at IS NULL AND v.archived_at IS NULL
         AND s.archived_at IS NULL AND c.archived_at IS NULL",
    ),
    columns: &PEOPLE_COLUMNS,
    sort: &[("starts_at", false), ("person", false)],
};

static PEOPLE_FIELDS: [Field; 2] = [
    Field {
        name: "appointment_id",
        label: "Appointment",
        kind: FieldKind::Choice,
        required: true,
        help: "",
    },
    Field {
        name: "user_id",
        label: "Person",
        kind: FieldKind::Choice,
        required: true,
        help: "Someone who works here then, and isn't booked anywhere else at that time.",
    },
];

impl ListResource for AppointmentPeople {
    const PATH: &'static str = "/appointment-people";
    const DEF: &'static ListDef = &PEOPLE_DEF;

    fn can_view(access: &Access) -> bool {
        can_open(access, SCREEN)
    }

    fn can_insert(access: &Access) -> bool {
        can_add(access, SCREEN)
    }

    fn restrict(access: &Access, qb: &mut QueryBuilder<Postgres>) {
        viewable(access, SCREEN).restrict("p.calendar_id", qb);
    }
}

impl Resource for AppointmentPeople {
    const NOUN: &'static str = "person booked";
    const FIELDS: &'static [Field] = &PEOPLE_FIELDS;
    const ARCHIVE: Option<&'static str> = Some("Cancel this booking");

    fn need(permission: Permission, scope: Scope) -> Need {
        Need::Screen(SCREEN, permission, scope)
    }

    async fn scope(conn: &mut PgConnection, id: Uuid) -> Result<Option<Scope>, sqlx::Error> {
        let appointment = sqlx::query_scalar!(
            "SELECT appointment_id FROM appointment_people WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .fetch_optional(&mut *conn)
        .await?;
        booking_scope(conn, appointment).await
    }

    async fn insert_scope(
        conn: &mut PgConnection,
        input: &Input,
    ) -> Result<Option<Scope>, sqlx::Error> {
        booking_scope(conn, input.id("appointment_id")).await
    }

    async fn choices(
        conn: &mut PgConnection,
        access: &Access,
    ) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
        Ok(HashMap::from([
            (
                "appointment_id",
                appointment_choices(conn, &viewable(access, SCREEN)).await?,
            ),
            ("user_id", people_choices(conn).await?),
        ]))
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT u.display_name || ', ' || a.name AS "title!",
                      p.appointment_id::text AS "appointment_id!", p.user_id::text AS "user_id!"
                 FROM appointment_people p
                 JOIN appointments a ON a.pkid = p.appointment_id
                 JOIN users u ON u.pkid = p.user_id
                WHERE p.pkid = $1 AND p.archived_at IS NULL"#,
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.title,
            values: HashMap::from([
                ("appointment_id".into(), r.appointment_id),
                ("user_id".into(), r.user_id),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar!(
            "INSERT INTO appointment_people (calendar_id, appointment_id, user_id, period,
                                             appointment_live, employment)
             SELECT a.calendar_id, a.pkid, u.pkid, a.period, a.is_live, u.employment
               FROM appointments a, users u
              WHERE a.pkid = $1 AND u.pkid = $2
             RETURNING pkid",
            input.id("appointment_id"),
            input.id("user_id"),
        )
        .fetch_one(conn)
        .await
    }

    /// The calendar never changes here, so the database refuses an appointment on another one.
    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE appointment_people p
                SET appointment_id = a.pkid, period = a.period, appointment_live = a.is_live,
                    user_id = u.pkid, employment = u.employment
               FROM appointments a, users u
              WHERE p.pkid = $1 AND p.archived_at IS NULL AND a.pkid = $2 AND u.pkid = $3",
            id,
            input.id("appointment_id"),
            input.id("user_id"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    async fn archive(conn: &mut PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
        let done = sqlx::query!(
            "UPDATE appointment_people SET archived_at = now() WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .execute(conn)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    fn explain(constraint: &str) -> Option<&'static str> {
        Some(match constraint {
            "appointment_people_on_appointment" => {
                "A booking can only move to an appointment on its own calendar."
            }
            "appointment_people_inside_employment" => {
                "That person doesn't work here for all of the appointment."
            }
            "appointment_people_no_double_booking" => {
                "That person is already booked somewhere else for some of that time."
            }
            other => return super::appointments::explain(other),
        })
    }
}

// ===== Rooms and studios =====

pub struct AppointmentResources;

static ROOM_COLUMNS: [Column; 6] = {
    let [cal, video, appt, starts, ends] = appointment_columns!();
    [
        cal,
        video,
        appt,
        Column {
            key: "room",
            label: "Room or studio",
            sql: "r.name",
            kind: Kind::Text,
            shown: true,
        },
        starts,
        ends,
    ]
};

static ROOM_DEF: ListDef = ListDef {
    code: "appointment_resources",
    title: "Rooms booked",
    from: "appointment_resources b
           JOIN appointments a ON a.pkid = b.appointment_id
           JOIN resources r ON r.pkid = b.resource_id
           JOIN videos v ON v.pkid = a.video_id
           JOIN series s ON s.pkid = v.series_id
           JOIN calendars c ON c.pkid = b.calendar_id",
    id: "b.pkid",
    live: Some(
        "b.archived_at IS NULL AND a.archived_at IS NULL AND v.archived_at IS NULL
         AND s.archived_at IS NULL AND c.archived_at IS NULL",
    ),
    columns: &ROOM_COLUMNS,
    sort: &[("starts_at", false), ("room", false)],
};

static ROOM_FIELDS: [Field; 2] = [
    Field {
        name: "appointment_id",
        label: "Appointment",
        kind: FieldKind::Choice,
        required: true,
        help: "",
    },
    Field {
        name: "resource_id",
        label: "Room or studio",
        kind: FieldKind::Choice,
        required: true,
        help: "A room can only be booked once at a time.",
    },
];

impl ListResource for AppointmentResources {
    const PATH: &'static str = "/appointment-resources";
    const DEF: &'static ListDef = &ROOM_DEF;

    fn can_view(access: &Access) -> bool {
        can_open(access, SCREEN)
    }

    fn can_insert(access: &Access) -> bool {
        can_add(access, SCREEN)
    }

    fn restrict(access: &Access, qb: &mut QueryBuilder<Postgres>) {
        viewable(access, SCREEN).restrict("b.calendar_id", qb);
    }
}

impl Resource for AppointmentResources {
    const NOUN: &'static str = "room booked";
    const FIELDS: &'static [Field] = &ROOM_FIELDS;
    const ARCHIVE: Option<&'static str> = Some("Cancel this booking");

    fn need(permission: Permission, scope: Scope) -> Need {
        Need::Screen(SCREEN, permission, scope)
    }

    async fn scope(conn: &mut PgConnection, id: Uuid) -> Result<Option<Scope>, sqlx::Error> {
        let appointment = sqlx::query_scalar!(
            "SELECT appointment_id FROM appointment_resources WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .fetch_optional(&mut *conn)
        .await?;
        booking_scope(conn, appointment).await
    }

    async fn insert_scope(
        conn: &mut PgConnection,
        input: &Input,
    ) -> Result<Option<Scope>, sqlx::Error> {
        booking_scope(conn, input.id("appointment_id")).await
    }

    /// Every live room: their names are not personal, and anyone booking needs to see them.
    async fn choices(
        conn: &mut PgConnection,
        access: &Access,
    ) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
        let rooms = sqlx::query!(
            "SELECT pkid, name FROM resources WHERE archived_at IS NULL ORDER BY lower(name)"
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|r| choice(r.pkid, r.name))
        .collect();
        Ok(HashMap::from([
            (
                "appointment_id",
                appointment_choices(conn, &viewable(access, SCREEN)).await?,
            ),
            ("resource_id", rooms),
        ]))
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT r.name || ', ' || a.name AS "title!",
                      b.appointment_id::text AS "appointment_id!",
                      b.resource_id::text AS "resource_id!"
                 FROM appointment_resources b
                 JOIN appointments a ON a.pkid = b.appointment_id
                 JOIN resources r ON r.pkid = b.resource_id
                WHERE b.pkid = $1 AND b.archived_at IS NULL"#,
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.title,
            values: HashMap::from([
                ("appointment_id".into(), r.appointment_id),
                ("resource_id".into(), r.resource_id),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar!(
            "INSERT INTO appointment_resources (calendar_id, appointment_id, resource_id, period,
                                                appointment_live)
             SELECT a.calendar_id, a.pkid, $2, a.period, a.is_live FROM appointments a
              WHERE a.pkid = $1
             RETURNING pkid",
            input.id("appointment_id"),
            input.id("resource_id"),
        )
        .fetch_one(conn)
        .await
    }

    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE appointment_resources b
                SET appointment_id = a.pkid, period = a.period, appointment_live = a.is_live,
                    resource_id = $3
               FROM appointments a
              WHERE b.pkid = $1 AND b.archived_at IS NULL AND a.pkid = $2",
            id,
            input.id("appointment_id"),
            input.id("resource_id"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    async fn archive(conn: &mut PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
        let done = sqlx::query!(
            "UPDATE appointment_resources SET archived_at = now() WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .execute(conn)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    fn explain(constraint: &str) -> Option<&'static str> {
        Some(match constraint {
            "appointment_resources_on_appointment" => {
                "A booking can only move to an appointment on its own calendar."
            }
            other => return super::appointments::explain(other),
        })
    }
}

// ===== Talent =====

pub struct TalentBookings;

/// The release status in words.
const RELEASE_SQL: &str = "CASE r.status WHEN 'ok' THEN 'In hand' WHEN 'expired' THEN 'Expired'
                                ELSE 'Missing' END";

static TALENT_COLUMNS: [Column; 8] = {
    let [cal, video, appt, starts, ends] = appointment_columns!();
    [
        cal,
        video,
        appt,
        Column {
            key: "talent",
            label: "Talent",
            sql: "t.name",
            kind: Kind::Text,
            shown: true,
        },
        Column {
            key: "part",
            label: "Part",
            sql: "b.part",
            kind: Kind::Text,
            shown: true,
        },
        Column {
            key: "release",
            label: "Release",
            sql: RELEASE_SQL,
            kind: Kind::Text,
            shown: true,
        },
        starts,
        ends,
    ]
};

static TALENT_DEF: ListDef = ListDef {
    code: "appointment_talent",
    title: "Talent booked",
    from: "appointment_talent b
           JOIN appointments a ON a.pkid = b.appointment_id
           JOIN talent t ON t.pkid = b.talent_id
           JOIN talent_release_status r ON r.talent_id = b.talent_id
           JOIN videos v ON v.pkid = a.video_id
           JOIN series s ON s.pkid = v.series_id
           JOIN calendars c ON c.pkid = b.calendar_id",
    id: "b.pkid",
    live: Some(
        "b.archived_at IS NULL AND a.archived_at IS NULL AND v.archived_at IS NULL
         AND s.archived_at IS NULL AND c.archived_at IS NULL",
    ),
    columns: &TALENT_COLUMNS,
    sort: &[("starts_at", false), ("talent", false)],
};

static TALENT_FIELDS: [Field; 3] = [
    Field {
        name: "appointment_id",
        label: "Appointment",
        kind: FieldKind::Choice,
        required: true,
        help: "",
    },
    Field {
        name: "talent_id",
        label: "Talent",
        kind: FieldKind::Choice,
        required: true,
        help: "Picked from the Talent list, which needs the Talent screen.",
    },
    Field {
        name: "part",
        label: "Part (optional)",
        kind: FieldKind::Text(200),
        required: false,
        help: "Such as Host, Guest or Extra.",
    },
];

impl ListResource for TalentBookings {
    const PATH: &'static str = "/talent-bookings";
    const DEF: &'static ListDef = &TALENT_DEF;

    fn can_view(access: &Access) -> bool {
        can_open(access, SCREEN)
    }

    fn can_insert(access: &Access) -> bool {
        can_add(access, SCREEN)
    }

    fn restrict(access: &Access, qb: &mut QueryBuilder<Postgres>) {
        viewable(access, SCREEN).restrict("b.calendar_id", qb);
    }
}

#[derive(Template)]
#[template(path = "shoots/talent_booking.html")]
struct TalentBookingPage {
    title: String,
    path: &'static str,
    id: Uuid,
    form: FormView,
    has_diagram: bool,
    notice: Option<&'static str>,
    csrf_token: String,
    appointment_id: Uuid,
    appointment: String,
    starts: String,
    /// None when the person can't see the calendar's releases.
    status: Option<String>,
    /// Their latest signed release, when the viewer may open the talent list.
    release_id: Option<Uuid>,
    /// Whether a release of theirs is in force now.
    in_force: bool,
    talent_id: Uuid,
    can_file: bool,
    file_action: String,
    can_archive: bool,
    your_zone: String,
    /// Now, as a date-time input wants it in the viewer's zone: the filing form's default.
    now_local: String,
}

impl Resource for TalentBookings {
    const NOUN: &'static str = "talent booking";
    const FIELDS: &'static [Field] = &TALENT_FIELDS;
    const ADDERS: &'static [Adder] = &[crate::shoots::company::ADD_TALENT];

    fn need(permission: Permission, scope: Scope) -> Need {
        Need::Screen(SCREEN, permission, scope)
    }

    async fn scope(conn: &mut PgConnection, id: Uuid) -> Result<Option<Scope>, sqlx::Error> {
        let appointment = sqlx::query_scalar!(
            "SELECT appointment_id FROM appointment_talent WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .fetch_optional(&mut *conn)
        .await?;
        booking_scope(conn, appointment).await
    }

    async fn insert_scope(
        conn: &mut PgConnection,
        input: &Input,
    ) -> Result<Option<Scope>, sqlx::Error> {
        booking_scope(conn, input.id("appointment_id")).await
    }

    /// Talent is offered only to people who can open the Talent list.
    async fn choices(
        conn: &mut PgConnection,
        access: &Access,
    ) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
        let talent = if company(access, Screen::Talent, Permission::View) {
            sqlx::query!(
                "SELECT pkid, name FROM talent WHERE archived_at IS NULL ORDER BY lower(name), created_at"
            )
            .fetch_all(&mut *conn)
            .await?
            .into_iter()
            .map(|t| choice(t.pkid, t.name))
            .collect()
        } else {
            Vec::new()
        };
        Ok(HashMap::from([
            (
                "appointment_id",
                appointment_choices(conn, &viewable(access, SCREEN)).await?,
            ),
            ("talent_id", talent),
        ]))
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT t.name || ', ' || a.name AS "title!",
                      b.appointment_id::text AS "appointment_id!",
                      b.talent_id::text AS "talent_id!", coalesce(b.part, '') AS "part!"
                 FROM appointment_talent b
                 JOIN appointments a ON a.pkid = b.appointment_id
                 JOIN talent t ON t.pkid = b.talent_id
                WHERE b.pkid = $1 AND b.archived_at IS NULL"#,
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.title,
            values: HashMap::from([
                ("appointment_id".into(), r.appointment_id),
                ("talent_id".into(), r.talent_id),
                ("part".into(), r.part),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar!(
            "INSERT INTO appointment_talent (calendar_id, appointment_id, talent_id, part)
             SELECT a.calendar_id, a.pkid, $2, $3 FROM appointments a WHERE a.pkid = $1
             RETURNING pkid",
            input.id("appointment_id"),
            input.id("talent_id"),
            input.opt_text("part"),
        )
        .fetch_one(conn)
        .await
    }

    /// The calendar never changes here, so the database refuses an appointment on another one.
    /// A signed release stays with the booking.
    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE appointment_talent SET appointment_id = $2, talent_id = $3, part = $4
              WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.id("appointment_id"),
            input.id("talent_id"),
            input.opt_text("part"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    /// Off the shoot: their release is no longer needed for the video.
    async fn archive(conn: &mut PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
        let done = sqlx::query!(
            "UPDATE appointment_talent SET archived_at = now() WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .execute(conn)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    fn explain(constraint: &str) -> Option<&'static str> {
        Some(match constraint {
            "appointment_talent_once" => "That person is already booked on this appointment.",
            "appointment_talent_part_ok" => "Leave the part empty or fill it in.",
            "appointment_talent_on_appointment" => {
                "A booking can only move to an appointment on its own calendar."
            }
            _ => return None,
        })
    }

    async fn page(ctx: PageContext<'_>) -> Result<Response, AppError> {
        let mut conn = ctx.pool.acquire().await?;
        let zone = ctx.signed_in.user.time_zone.as_str();
        let b = sqlx::query!(
            r#"SELECT b.appointment_id, a.name, to_char(a.starts_at AT TIME ZONE $2, $3) AS "starts!",
                      r.status AS "status!", r.release_id, b.talent_id,
                      to_char(now() AT TIME ZONE $2, $4) AS "now_local!"
                 FROM appointment_talent b
                 JOIN appointments a ON a.pkid = b.appointment_id
                 JOIN talent_release_status r ON r.talent_id = b.talent_id
                WHERE b.pkid = $1"#,
            ctx.id,
            zone,
            SHOW_TIME,
            INPUT_TIME
        )
        .fetch_one(&mut *conn)
        .await?;
        let access = &ctx.signed_in.access;
        let sees_releases = access.allows(Screen::Releases, Permission::View, ctx.scope);
        render(TalentBookingPage {
            title: ctx.record.title,
            path: Self::PATH,
            id: ctx.id,
            has_diagram: ctx.form.has_diagram(),
            form: ctx.form,
            notice: ctx.notice,
            csrf_token: ctx.csrf_token.to_string(),
            appointment_id: b.appointment_id,
            appointment: b.name,
            starts: b.starts,
            status: sees_releases.then(|| {
                match b.status.as_str() {
                    "ok" => "In hand",
                    "expired" => "Expired",
                    _ => "Missing: nothing signed yet",
                }
                .to_string()
            }),
            in_force: b.status == "ok",
            release_id: b
                .release_id
                .filter(|_| company(access, Screen::Talent, Permission::View)),
            talent_id: b.talent_id,
            can_file: company(access, Screen::Talent, Permission::Insert),
            file_action: format!("{}/{}/release", Self::PATH, ctx.id),
            can_archive: write::allowed(
                access,
                Need::Screen(SCREEN, Permission::Delete, ctx.scope),
            ),
            your_zone: zone.to_string(),
            now_local: b.now_local,
        })
    }
}
