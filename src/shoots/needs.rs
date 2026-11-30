//! Shoot needs: everything a shoot needs that someone has to arrange (food, rented gear, an
//! outside location, a permit, transport, hair and makeup, props, the call sheet). One table
//! for all of them: the need type is a workflow subtype, and each type is offered only the
//! workflows tagged for it (the database refuses any other). A need is due at the shoot's start
//! plus an offset, and each stage of its workflow has a T-minus counted back from then, so
//! moving the shoot moves every deadline. They are on the Shoot needs screen, on the shoot's
//! calendar.

use std::collections::HashMap;

use askama::Template;
use axum::{response::Response, routing::post, Router};
use sqlx::{PgConnection, Postgres, QueryBuilder};
use uuid::Uuid;

use super::{appointment_choices, appointment_scope};
use crate::{
    access::{Access, Permission, Scope, Screen},
    admin::SHOW_TIME,
    crud::{
        form::{Choice, Field, FieldKind, FormView, Input},
        list::{Column, Kind, ListDef},
        write::Need,
        ListResource, PageContext, Record, Resource,
    },
    error::{render, AppError},
    planning::{
        can_add, can_open, choice, database_error,
        steps::{self, StageView, Stepped},
        viewable, workflow_choices,
    },
    AppState,
};

pub struct ShootNeeds;

pub const KIND: workflow::Kind = workflow::Kind("shoot_need");
const SCREEN: Screen = Screen::ShootNeeds;

pub fn routes() -> Router<AppState> {
    Router::new().route(
        &format!("{}/{{id}}/step", ShootNeeds::PATH),
        post(steps::step::<ShootNeeds>),
    )
}

/// The deadline of the stage a need is in now (NULL when that stage has none).
const STAGE_DUE_SQL: &str = "local_to_utc(t.due_local - su.due_before, t.zone)";

static COLUMNS: [Column; 11] = [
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
        shown: false,
    },
    Column {
        key: "appointment",
        label: "Shoot",
        sql: "a.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "type",
        label: "Type",
        sql: "st.label",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "name",
        label: "Need",
        sql: "n.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "stage",
        label: "Stage",
        sql: "coalesce(su.label, ws.label)",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "stage_due",
        label: "Next step by",
        sql: STAGE_DUE_SQL,
        kind: Kind::Time,
        shown: true,
    },
    Column {
        key: "due_at",
        label: "Needed at",
        sql: "t.due_at",
        kind: Kind::Time,
        shown: true,
    },
    Column {
        key: "vendor",
        label: "Vendor",
        sql: "coalesce(vd.name, 'In-house')",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "reference",
        label: "Reference",
        sql: "n.reference",
        kind: Kind::Text,
        shown: false,
    },
    Column {
        key: "late",
        label: "Running late",
        sql: "coalesce(local_to_utc(t.due_local - su.due_before, t.zone) <= now(), FALSE)",
        kind: Kind::Bool,
        shown: false,
    },
];

static DEF: ListDef = ListDef {
    code: "shoot_needs",
    title: "Shoot needs",
    from: "shoot_needs n
           JOIN shoot_need_times t ON t.need_id = n.pkid
           JOIN appointments a ON a.pkid = n.appointment_id
           JOIN videos v ON v.pkid = a.video_id
           JOIN series s ON s.pkid = v.series_id
           JOIN calendars c ON c.pkid = n.calendar_id
           JOIN workflow_subtypes st ON st.kind = n.workflow_kind AND st.code = n.workflow_subtype
           JOIN workflow_state_usage su ON su.workflow_id = n.workflow_id AND su.state_id = n.state_id
           JOIN workflow_states ws ON ws.pkid = n.state_id
           LEFT JOIN vendors vd ON vd.pkid = n.vendor_id",
    id: "n.pkid",
    live: Some(
        "n.archived_at IS NULL AND a.archived_at IS NULL AND v.archived_at IS NULL
         AND s.archived_at IS NULL AND c.archived_at IS NULL",
    ),
    columns: &COLUMNS,
    sort: &[("due_at", false), ("name", false)],
};

static FIELDS: [Field; 9] = [
    Field {
        name: "appointment_id",
        label: "Shoot",
        kind: FieldKind::Choice,
        required: true,
        help: "",
    },
    Field {
        name: "need_type",
        label: "Type",
        kind: FieldKind::Choice,
        required: true,
        help:
            "Food, rented gear, a permit and so on. Each type runs on the workflows tagged for it.",
    },
    Field {
        name: "name",
        label: "What is needed",
        kind: FieldKind::Text(200),
        required: true,
        help: "Such as Crew lunch for 8, City film permit, or Two more lights.",
    },
    Field {
        name: "needed_offset",
        label: "Needed this long after the shoot starts",
        kind: FieldKind::Duration,
        required: true,
        help: "Such as 4 hours for lunch; 0 is call time. It must be within the shoot.",
    },
    Field {
        name: "vendor_id",
        label: "Vendor (optional)",
        kind: FieldKind::Choice,
        required: false,
        help: "Empty: done in-house.",
    },
    Field {
        name: "new_vendor",
        label: "Or a new vendor's name",
        kind: FieldKind::Text(200),
        required: false,
        help: "Adds the vendor to the company's list, unless one by that name is there already. \
               Used only when no vendor is picked above.",
    },
    Field {
        name: "reference",
        label: "Reference (optional)",
        kind: FieldKind::Text(200),
        required: false,
        help: "The order, booking or permit number.",
    },
    Field {
        name: "details",
        label: "Details",
        kind: FieldKind::Markdown,
        required: false,
        help: "Markdown: the menu and dietary notes, what the permit covers, a shopping checklist.",
    },
    Field {
        name: "workflow_id",
        label: "Workflow (optional)",
        kind: FieldKind::Choice,
        required: false,
        help: "Empty: the first one offered for its type, or the one it is on now.",
    },
];

impl ListResource for ShootNeeds {
    const PATH: &'static str = "/shoot-needs";
    const DEF: &'static ListDef = &DEF;

    fn can_view(access: &Access) -> bool {
        can_open(access, SCREEN)
    }

    fn can_insert(access: &Access) -> bool {
        can_add(access, SCREEN)
    }

    fn restrict(access: &Access, qb: &mut QueryBuilder<Postgres>) {
        viewable(access, SCREEN).restrict("n.calendar_id", qb);
    }
}

/// A stage deadline on a need's page.
struct Deadline {
    stage: String,
    due: String,
    current: bool,
}

#[derive(Template)]
#[template(path = "shoots/shoot_need.html")]
struct NeedPage {
    title: String,
    path: &'static str,
    id: Uuid,
    form: FormView,
    has_diagram: bool,
    notice: Option<&'static str>,
    csrf_token: String,
    appointment_id: Uuid,
    appointment: String,
    need_type: String,
    due: String,
    vendor: String,
    stage: StageView,
    deadlines: Vec<Deadline>,
    can_step: bool,
    can_archive: bool,
    your_zone: String,
    /// The rented pieces, on a rental need.
    rented: Option<Vec<crate::gear::equipment::Piece>>,
    /// Tagged models, for entering a rented piece.
    models: Vec<Choice>,
    sees_equipment: bool,
}

/// The vendor a form picked, or the one its new name adds (or matches).
async fn vendor(conn: &mut PgConnection, input: &Input) -> Result<Option<Uuid>, sqlx::Error> {
    if let Some(id) = input.id("vendor_id") {
        return Ok(Some(id));
    }
    let Some(name) = input.opt_text("new_vendor") else {
        return Ok(None);
    };
    let found = sqlx::query_scalar!(
        "SELECT pkid FROM vendors WHERE lower(name) = lower($1) AND archived_at IS NULL",
        name
    )
    .fetch_optional(&mut *conn)
    .await?;
    match found {
        Some(id) => Ok(Some(id)),
        None => sqlx::query_scalar!(
            "INSERT INTO vendors (name) VALUES ($1) RETURNING pkid",
            name
        )
        .fetch_one(conn)
        .await
        .map(Some),
    }
}

/// The code of the need type a form picked (a shoot-need subtype).
async fn subtype(conn: &mut PgConnection, input: &Input) -> Result<String, sqlx::Error> {
    sqlx::query_scalar!(
        "SELECT code FROM workflow_subtypes WHERE pkid = $1 AND kind = 'shoot_need'",
        input.id("need_type")
    )
    .fetch_one(conn)
    .await
}

impl Resource for ShootNeeds {
    const NOUN: &'static str = "shoot need";
    const FIELDS: &'static [Field] = &FIELDS;
    const ARCHIVE: Option<&'static str> =
        Some("Archive (added by mistake; to call it off, cancel it)");

    fn need(permission: Permission, scope: Scope) -> Need {
        Need::Screen(SCREEN, permission, scope)
    }

    async fn scope(conn: &mut PgConnection, id: Uuid) -> Result<Option<Scope>, sqlx::Error> {
        let appointment = sqlx::query_scalar!(
            "SELECT appointment_id FROM shoot_needs WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .fetch_optional(&mut *conn)
        .await?;
        appointment_scope(conn, appointment).await
    }

    async fn insert_scope(
        conn: &mut PgConnection,
        input: &Input,
    ) -> Result<Option<Scope>, sqlx::Error> {
        appointment_scope(conn, input.id("appointment_id")).await
    }

    async fn choices(
        conn: &mut PgConnection,
        access: &Access,
    ) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
        let types = sqlx::query!(
            "SELECT pkid, label FROM workflow_subtypes
              WHERE kind = 'shoot_need' AND is_active ORDER BY sort_order"
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|t| choice(t.pkid, t.label))
        .collect();
        let vendors = sqlx::query!(
            "SELECT pkid, name FROM vendors WHERE archived_at IS NULL ORDER BY lower(name)"
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|v| choice(v.pkid, v.name))
        .collect();
        Ok(HashMap::from([
            (
                "appointment_id",
                appointment_choices(conn, &viewable(access, SCREEN)).await?,
            ),
            ("need_type", types),
            ("vendor_id", vendors),
            ("workflow_id", workflow_choices(conn, KIND).await?),
        ]))
    }

    async fn new_values(
        _conn: &mut PgConnection,
        _signed_in: &crate::auth::SignedIn,
    ) -> Result<HashMap<String, String>, sqlx::Error> {
        Ok(HashMap::from([("needed_offset".into(), "0".into())]))
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT n.name, n.appointment_id::text AS "appointment_id!",
                      st.pkid::text AS "need_type!", n.needed_offset::text AS "needed_offset!",
                      coalesce(n.vendor_id::text, '') AS "vendor_id!",
                      coalesce(n.reference, '') AS "reference!", n.details,
                      n.workflow_id::text AS "workflow_id!"
                 FROM shoot_needs n
                 JOIN workflow_subtypes st ON st.kind = n.workflow_kind AND st.code = n.workflow_subtype
                WHERE n.pkid = $1 AND n.archived_at IS NULL"#,
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.name.clone(),
            values: HashMap::from([
                ("appointment_id".into(), r.appointment_id),
                ("need_type".into(), r.need_type),
                ("name".into(), r.name),
                ("needed_offset".into(), r.needed_offset),
                ("vendor_id".into(), r.vendor_id),
                ("new_vendor".into(), String::new()),
                ("reference".into(), r.reference),
                ("details".into(), r.details),
                ("workflow_id".into(), r.workflow_id),
            ]),
        }))
    }

    /// A picked workflow starts in its first stage; the database refuses one not tagged for the
    /// need's type. With none picked, the first one offered for the type.
    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        let subtype = subtype(&mut *conn, input).await?;
        let at = match input.id("workflow_id") {
            Some(workflow_id) => workflow::At {
                workflow_id,
                state_id: sqlx::query_scalar!(
                    "SELECT state_id FROM workflow_state_usage WHERE workflow_id = $1 AND is_initial",
                    workflow_id
                )
                .fetch_one(&mut *conn)
                .await?,
            },
            None => workflow::start(&mut *conn, &KIND, None, Some(&subtype))
                .await
                .map_err(database_error)?,
        };
        let vendor = vendor(&mut *conn, input).await?;
        sqlx::query_scalar!(
            "INSERT INTO shoot_needs (workflow_id, state_id, workflow_subtype, calendar_id,
                                      appointment_id, period, appointment_live, name, details,
                                      vendor_id, reference, needed_offset)
             SELECT $2, $3, $4, a.calendar_id, a.pkid, a.period, a.is_live, $5, $6, $7, $8,
                    $9::text::interval
               FROM appointments a WHERE a.pkid = $1
             RETURNING pkid",
            input.id("appointment_id"),
            at.workflow_id,
            at.state_id,
            subtype,
            input.text("name"),
            input.text("details"),
            vendor,
            input.opt_text("reference"),
            input.text("needed_offset"),
        )
        .fetch_one(conn)
        .await
    }

    /// The calendar never changes here, so the database refuses a shoot on another calendar.
    /// Changing the type keeps the workflow unless another is picked, and is refused when the
    /// workflow isn't tagged for the new type.
    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        let subtype = subtype(&mut *conn, input).await?;
        let vendor = vendor(&mut *conn, input).await?;
        sqlx::query!(
            "UPDATE shoot_needs n
                SET appointment_id = a.pkid, period = a.period, appointment_live = a.is_live,
                    workflow_subtype = $3, name = $4, details = $5, vendor_id = $6,
                    reference = $7, needed_offset = $8::text::interval,
                    workflow_id = coalesce($9, n.workflow_id)
               FROM appointments a
              WHERE n.pkid = $1 AND n.archived_at IS NULL AND a.pkid = $2",
            id,
            input.id("appointment_id"),
            subtype,
            input.text("name"),
            input.text("details"),
            vendor,
            input.opt_text("reference"),
            input.text("needed_offset"),
            input.id("workflow_id"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    async fn archive(conn: &mut PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
        let done = sqlx::query!(
            "UPDATE shoot_needs SET archived_at = now() WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .execute(conn)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    fn explain(constraint: &str) -> Option<&'static str> {
        Some(match constraint {
            "shoot_needs_workflow_for_type" => {
                "That workflow isn't meant for this type of need. Pick one tagged for it, or \
                 leave the workflow empty."
            }
            "shoot_needs_due_during_shoot" => {
                "A need must be due during the shoot: 0 or more after it starts, and before it ends."
            }
            "shoot_needs_name_unique" => "That shoot already has a need with that name.",
            "shoot_needs_reference_ok" => "Leave the reference empty or fill it in.",
            "shoot_needs_on_appointment" => {
                "A need can only move to a shoot on its own calendar."
            }
            other => return crate::gear::equipment::explain(other),
        })
    }

    async fn text(
        conn: &mut PgConnection,
        id: Uuid,
        field: &str,
    ) -> Result<Option<String>, sqlx::Error> {
        if field != "details" {
            return Ok(None);
        }
        sqlx::query_scalar!(
            "SELECT details FROM shoot_needs WHERE pkid = $1 AND archived_at IS NULL FOR UPDATE",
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
        if field == "details" {
            sqlx::query!(
                "UPDATE shoot_needs SET details = $2 WHERE pkid = $1",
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
        let n = sqlx::query!(
            r#"SELECT n.appointment_id, a.name AS appointment, st.label AS need_type,
                      to_char(t.due_at AT TIME ZONE $2, $3) AS "due!",
                      coalesce(vd.name, 'In-house') AS "vendor!", n.workflow_id, n.state_id,
                      n.workflow_subtype
                 FROM shoot_needs n
                 JOIN shoot_need_times t ON t.need_id = n.pkid
                 JOIN appointments a ON a.pkid = n.appointment_id
                 JOIN workflow_subtypes st ON st.kind = n.workflow_kind AND st.code = n.workflow_subtype
                 LEFT JOIN vendors vd ON vd.pkid = n.vendor_id
                WHERE n.pkid = $1"#,
            ctx.id,
            zone,
            SHOW_TIME
        )
        .fetch_one(&mut *conn)
        .await?;
        // Every stage with a T-minus from the current one on, counted back from when it is due.
        let deadlines = sqlx::query!(
            r#"SELECT coalesce(nxt.label, ws.label) AS "stage!",
                      to_char(local_to_utc(t.due_local - nxt.due_before, t.zone) AT TIME ZONE $2, $3)
                        AS "due!",
                      nxt.state_id = n.state_id AS "current!"
                 FROM shoot_needs n
                 JOIN shoot_need_times t ON t.need_id = n.pkid
                 JOIN workflow_state_usage cur ON cur.workflow_id = n.workflow_id
                                              AND cur.state_id = n.state_id
                 JOIN workflow_state_usage nxt ON nxt.workflow_id = n.workflow_id
                                              AND nxt.sort_order >= cur.sort_order
                                              AND nxt.due_before IS NOT NULL
                 JOIN workflow_states ws ON ws.pkid = nxt.state_id
                WHERE n.pkid = $1
                ORDER BY nxt.sort_order"#,
            ctx.id,
            zone,
            SHOW_TIME
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|d| Deadline {
            stage: d.stage,
            due: d.due,
            current: d.current,
        })
        .collect();
        let stage = steps::stage_view(
            &mut conn,
            &workflow::At {
                workflow_id: n.workflow_id,
                state_id: n.state_id,
            },
        )
        .await?;
        let access = &ctx.signed_in.access;
        let can_step = access.allows(SCREEN, Permission::Modify, ctx.scope);
        let rented = if n.workflow_subtype == "rental" {
            Some(crate::gear::rentals::rented(&mut conn, ctx.id).await?)
        } else {
            None
        };
        let models = if rented.is_some() && can_step {
            crate::gear::model_choices(&mut conn, Some(true)).await?
        } else {
            Vec::new()
        };
        render(NeedPage {
            title: ctx.record.title,
            path: Self::PATH,
            id: ctx.id,
            has_diagram: ctx.form.has_diagram(),
            form: ctx.form,
            notice: ctx.notice,
            csrf_token: ctx.csrf_token.to_string(),
            appointment_id: n.appointment_id,
            appointment: n.appointment,
            need_type: n.need_type,
            due: n.due,
            vendor: n.vendor,
            stage,
            deadlines,
            can_step,
            can_archive: access.allows(SCREEN, Permission::Delete, ctx.scope),
            your_zone: zone.to_string(),
            rented,
            models,
            sees_equipment: access.allows(Screen::Equipment, Permission::View, Scope::Company),
        })
    }
}

impl Stepped for ShootNeeds {
    async fn lock(conn: &mut PgConnection, id: Uuid) -> Result<Option<workflow::At>, sqlx::Error> {
        sqlx::query_as!(
            workflow::At,
            "SELECT workflow_id, state_id FROM shoot_needs
              WHERE pkid = $1 AND archived_at IS NULL FOR UPDATE",
            id
        )
        .fetch_optional(conn)
        .await
    }

    async fn move_to(
        conn: &mut PgConnection,
        id: Uuid,
        to_state_id: Uuid,
    ) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE shoot_needs SET state_id = $2 WHERE pkid = $1",
            id,
            to_state_id
        )
        .execute(&mut *conn)
        .await?;
        // A returned or cancelled hire sends its rented pieces back.
        crate::gear::rentals::after_step(conn, id, to_state_id).await
    }
}
