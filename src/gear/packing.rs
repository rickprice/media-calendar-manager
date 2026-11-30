//! The Packing screen, on the appointment's calendar: packages (one crate packed for one
//! appointment), what each needs by model, the tagged pieces in it and the counted supplies.
//! A package can start from a kit list (its lines become the needs) or from a kit (the crate
//! and everything in it now are added too). Each piece is ticked as it goes in, scanned out
//! when the crate leaves and back in after; scanning a case covers what is inside it. The
//! checklist prints.

use std::collections::HashMap;

use askama::Template;
use axum::{
    extract::{Path, State},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
    Form, Router,
};
use serde::Deserialize;
use sqlx::{PgConnection, Postgres, QueryBuilder};
use tower_sessions::Session;
use uuid::Uuid;

use super::{
    equipment, finish, item_by_tag,
    kits::{kit_choices, kit_list_choices},
    model_choices, state_id,
};
use crate::{
    access::{Access, Calendars, Permission, Scope, Screen},
    admin::SHOW_TIME,
    audit::RequestMeta,
    auth::SignedIn,
    crud::{
        self,
        form::{Choice, Field, FieldKind, FormView, Input},
        list::{Column, Kind, ListDef},
        write::{self, Need},
        ListResource, PageContext, Record, Resource,
    },
    error::{render, AppError},
    planning::{can_add, can_open, on, viewable},
    shoots::{appointment_choices, appointment_scope},
    AppState,
};

const SCREEN: Screen = Screen::Packages;

pub fn routes() -> Router<AppState> {
    let path = Packages::PATH;
    Router::new()
        .route(&format!("{path}/{{id}}/add-item"), post(add_item))
        .route(&format!("{path}/{{id}}/packed"), post(tick_packed))
        .route(&format!("{path}/{{id}}/remove-item"), post(remove_item))
        .route(&format!("{path}/{{id}}/check-out"), post(check_out))
        .route(&format!("{path}/{{id}}/check-in"), post(check_in))
        .route(&format!("{path}/{{id}}/checklist"), get(checklist))
        .route(&format!("{}/{{id}}", PackedItems::PATH), get(packed_item))
}

fn need(permission: Permission, scope: Scope) -> Need {
    Need::Screen(SCREEN, permission, scope)
}

/// The calendar a live package is on (its appointment, video, series and calendar live too).
pub async fn package_scope(
    conn: &mut PgConnection,
    package_id: Option<Uuid>,
) -> Result<Option<Scope>, sqlx::Error> {
    let Some(package_id) = package_id else {
        return Ok(None);
    };
    let appointment = sqlx::query_scalar!(
        "SELECT appointment_id FROM packages WHERE pkid = $1 AND archived_at IS NULL",
        package_id
    )
    .fetch_optional(&mut *conn)
    .await?;
    appointment_scope(conn, appointment).await
}

/// The live packages of live appointments on `calendars`.
async fn package_choices(
    conn: &mut PgConnection,
    calendars: &Calendars,
) -> Result<Vec<Choice>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT p.pkid, p.calendar_id,
                  c.name || ': ' || a.name || ' ('
                    || to_char(a.starts_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') || ' UTC), '
                    || p.name AS "label!"
             FROM packages p
             JOIN appointments a ON a.pkid = p.appointment_id AND a.archived_at IS NULL
             JOIN videos v ON v.pkid = a.video_id AND v.archived_at IS NULL
             JOIN calendars c ON c.pkid = p.calendar_id AND c.archived_at IS NULL
            WHERE p.archived_at IS NULL
            ORDER BY lower(c.name), a.starts_at, lower(p.name)"#
    )
    .fetch_all(conn)
    .await?;
    Ok(on(
        calendars,
        rows.into_iter()
            .map(|r| (r.pkid, r.calendar_id, r.label))
            .collect(),
    ))
}

/// Adds a piece and everything inside it now to a package, skipping what is in it already.
/// A friendly check names the first piece that isn't Ready; the trigger has the last word.
async fn pack_tree(
    conn: &mut PgConnection,
    package_id: Uuid,
    item_id: Uuid,
) -> Result<Result<(), String>, sqlx::Error> {
    let not_ready = sqlx::query!(
        r#"WITH RECURSIVE tree AS (
               SELECT $1::uuid AS item_id
               UNION ALL
               SELECT c.item_id FROM equipment_contents c JOIN tree t ON c.container_id = t.item_id
                WHERE c.removed_at IS NULL)
           SELECT m.name || ' #' || i.asset_tag AS "label!", coalesce(su.label, ws.label) AS "state!"
             FROM tree t
             JOIN equipment_items i ON i.pkid = t.item_id AND i.archived_at IS NULL
             JOIN equipment_models m ON m.pkid = i.model_id
             JOIN workflow_state_usage su ON su.workflow_id = i.workflow_id AND su.state_id = i.state_id
             JOIN workflow_states ws ON ws.pkid = i.state_id
            WHERE ws.code <> 'ready'
            LIMIT 1"#,
        item_id
    )
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(p) = not_ready {
        return Ok(Err(format!(
            "{} is {}, and only Ready gear can be packed.",
            p.label, p.state
        )));
    }
    insert_tree(conn, package_id, item_id).await?;
    Ok(Ok(()))
}

/// Adds a piece and everything inside it now, skipping what is in the package already. The
/// trigger refuses the lot if any of it isn't Ready.
async fn insert_tree(
    conn: &mut PgConnection,
    package_id: Uuid,
    item_id: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "WITH RECURSIVE tree AS (
             SELECT $2::uuid AS item_id
             UNION ALL
             SELECT c.item_id FROM equipment_contents c JOIN tree t ON c.container_id = t.item_id
              WHERE c.removed_at IS NULL)
         INSERT INTO package_items (calendar_id, package_id, item_id, period, package_live)
         SELECT p.calendar_id, p.pkid, i.pkid, p.period, p.is_live
           FROM packages p
          CROSS JOIN tree t
           JOIN equipment_items i ON i.pkid = t.item_id AND i.archived_at IS NULL
          WHERE p.pkid = $1
            AND NOT EXISTS (SELECT 1 FROM package_items x
                             WHERE x.package_id = p.pkid AND x.item_id = i.pkid
                               AND x.archived_at IS NULL)",
        package_id,
        item_id
    )
    .execute(conn)
    .await?;
    Ok(())
}

// ===== Packages =====

pub struct Packages;

static COLUMNS: [Column; 8] = [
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
        key: "name",
        label: "Package",
        sql: "p.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "pieces",
        label: "Pieces",
        sql: "(SELECT count(*) FROM package_items pi
                WHERE pi.package_id = p.pkid AND pi.archived_at IS NULL)",
        kind: Kind::Int,
        shown: true,
    },
    Column {
        key: "packed",
        label: "All packed",
        sql: "NOT EXISTS (SELECT 1 FROM package_items pi WHERE pi.package_id = p.pkid
                             AND pi.archived_at IS NULL AND pi.packed_at IS NULL)",
        kind: Kind::Bool,
        shown: true,
    },
    Column {
        key: "out",
        label: "Still out",
        sql: "(SELECT count(*) FROM package_items pi WHERE pi.package_id = p.pkid
                  AND pi.archived_at IS NULL AND pi.checked_out_at IS NOT NULL
                  AND pi.checked_in_at IS NULL)",
        kind: Kind::Int,
        shown: false,
    },
];

static DEF: ListDef = ListDef {
    code: "packages",
    title: "Packages",
    from: "packages p
           JOIN appointments a ON a.pkid = p.appointment_id
           JOIN videos v ON v.pkid = a.video_id
           JOIN series s ON s.pkid = v.series_id
           JOIN calendars c ON c.pkid = p.calendar_id",
    id: "p.pkid",
    live: Some(
        "p.archived_at IS NULL AND a.archived_at IS NULL AND v.archived_at IS NULL
         AND s.archived_at IS NULL AND c.archived_at IS NULL",
    ),
    columns: &COLUMNS,
    sort: &[("starts_at", false), ("name", false)],
};

static FIELDS: [Field; 5] = [
    Field {
        name: "appointment_id",
        label: "Appointment",
        kind: FieldKind::Choice,
        required: true,
        help: "",
    },
    Field {
        name: "name",
        label: "Name",
        kind: FieldKind::Text(200),
        required: true,
        help: "Such as Crate 1: camera.",
    },
    Field {
        name: "kit_id",
        label: "Book a kit (optional, only when making it)",
        kind: FieldKind::Choice,
        required: false,
        help: "Adds the kit's crate and everything in it now, and its kit list as what the \
               package needs. All of it must be Ready.",
    },
    Field {
        name: "package_template_id",
        label: "Pack from a kit list (optional, only when making it)",
        kind: FieldKind::Choice,
        required: false,
        help: "Copies the list into what the package needs; change it afterwards as you like. \
               Empty with a kit: the kit's own list.",
    },
    Field {
        name: "notes",
        label: "Notes",
        kind: FieldKind::Markdown,
        required: false,
        help: "Markdown.",
    },
];

impl ListResource for Packages {
    const PATH: &'static str = "/packages";
    const DEF: &'static ListDef = &DEF;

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

struct NeedLine {
    pkid: Uuid,
    model: String,
    quantity: i32,
    have: i64,
}

struct ItemLine {
    pkid: Uuid,
    item_id: Uuid,
    tag: i64,
    label: String,
    inside: String,
    state: String,
    packed: bool,
    out: bool,
    back: bool,
}

struct SupplyLine {
    pkid: Uuid,
    model: String,
    quantity: i32,
}

#[derive(Template)]
#[template(path = "gear/package.html")]
struct PackagePage {
    title: String,
    path: &'static str,
    id: Uuid,
    form: FormView,
    has_diagram: bool,
    notice: Option<&'static str>,
    csrf_token: String,
    appointment_id: Uuid,
    appointment: String,
    calendar: String,
    when: String,
    your_zone: String,
    kit: Option<String>,
    needs: Vec<NeedLine>,
    items: Vec<ItemLine>,
    supplies: Vec<SupplyLine>,
    sees_equipment: bool,
    can_add: bool,
    can_modify: bool,
    can_remove: bool,
}

#[derive(Template)]
#[template(path = "gear/checklist.html")]
struct ChecklistPage {
    title: String,
    path: &'static str,
    id: Uuid,
    appointment: String,
    when: String,
    your_zone: String,
    needs: Vec<NeedLine>,
    items: Vec<ItemLine>,
    supplies: Vec<SupplyLine>,
}

/// What a package page and its checklist show, in the viewer's zone.
struct Contents {
    appointment_id: Uuid,
    appointment: String,
    calendar: String,
    when: String,
    kit: Option<String>,
    needs: Vec<NeedLine>,
    items: Vec<ItemLine>,
    supplies: Vec<SupplyLine>,
}

async fn contents(conn: &mut PgConnection, id: Uuid, zone: &str) -> Result<Contents, sqlx::Error> {
    let p = sqlx::query!(
        r#"SELECT p.appointment_id, a.name AS appointment, c.name AS calendar,
                  to_char(a.starts_at AT TIME ZONE $2, $3) || ' to '
                    || to_char(a.ends_at AT TIME ZONE $2, $3) AS "when!",
                  k.name AS "kit?"
             FROM packages p
             JOIN appointments a ON a.pkid = p.appointment_id
             JOIN calendars c ON c.pkid = p.calendar_id
             LEFT JOIN kit_bookings kb ON kb.package_id = p.pkid
             LEFT JOIN kits k ON k.pkid = kb.kit_id
            WHERE p.pkid = $1"#,
        id,
        zone,
        SHOW_TIME
    )
    .fetch_one(&mut *conn)
    .await?;
    let needs = sqlx::query!(
        r#"SELECT n.pkid, m.name, n.quantity,
                  CASE WHEN m.is_tagged
                       THEN (SELECT count(*) FROM package_items pi
                               JOIN equipment_items i ON i.pkid = pi.item_id
                              WHERE pi.package_id = n.package_id AND pi.archived_at IS NULL
                                AND i.model_id = m.pkid)
                       ELSE (SELECT coalesce(sum(s.quantity), 0) FROM package_supplies s
                              WHERE s.package_id = n.package_id AND s.archived_at IS NULL
                                AND s.model_id = m.pkid)
                  END::bigint AS "have!"
             FROM package_needs n JOIN equipment_models m ON m.pkid = n.model_id
            WHERE n.package_id = $1 AND n.archived_at IS NULL
            ORDER BY m.nest_rank, lower(m.name)"#,
        id
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|n| NeedLine {
        pkid: n.pkid,
        model: n.name,
        quantity: n.quantity,
        have: n.have,
    })
    .collect();
    let items = sqlx::query!(
        r#"SELECT pi.pkid, i.pkid AS item_id, i.asset_tag,
                  m.name || coalesce(' (' || i.nickname || ')', '') AS "label!",
                  coalesce(w.holders, '') AS "inside!",
                  coalesce(su.label, ws.label) AS "state!",
                  pi.packed_at IS NOT NULL AS "packed!", pi.checked_out_at IS NOT NULL AS "out!",
                  pi.checked_in_at IS NOT NULL AS "back!"
             FROM package_items pi
             JOIN equipment_items i ON i.pkid = pi.item_id
             JOIN equipment_models m ON m.pkid = i.model_id
             JOIN workflow_state_usage su ON su.workflow_id = i.workflow_id AND su.state_id = i.state_id
             JOIN workflow_states ws ON ws.pkid = i.state_id
             LEFT JOIN equipment_whereabouts w ON w.item_id = i.pkid
            WHERE pi.package_id = $1 AND pi.archived_at IS NULL
            ORDER BY i.nest_rank, lower(m.name), i.asset_tag"#,
        id
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|r| ItemLine {
        pkid: r.pkid,
        item_id: r.item_id,
        tag: r.asset_tag,
        label: r.label,
        inside: r.inside,
        state: r.state,
        packed: r.packed,
        out: r.out,
        back: r.back,
    })
    .collect();
    let supplies = sqlx::query!(
        "SELECT s.pkid, m.name, s.quantity FROM package_supplies s
           JOIN equipment_models m ON m.pkid = s.model_id
          WHERE s.package_id = $1 AND s.archived_at IS NULL
          ORDER BY lower(m.name)",
        id
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|s| SupplyLine {
        pkid: s.pkid,
        model: s.name,
        quantity: s.quantity,
    })
    .collect();
    Ok(Contents {
        appointment_id: p.appointment_id,
        appointment: p.appointment,
        calendar: p.calendar,
        when: p.when,
        kit: p.kit,
        needs,
        items,
        supplies,
    })
}

fn explain(constraint: &str) -> Option<&'static str> {
    equipment::explain(constraint).or_else(|| crate::shoots::appointments::explain(constraint))
}

impl Resource for Packages {
    const NOUN: &'static str = "package";
    const FIELDS: &'static [Field] = &FIELDS;
    const ARCHIVE: Option<&'static str> = Some("Archive (frees its gear)");

    fn need(permission: Permission, scope: Scope) -> Need {
        need(permission, scope)
    }

    async fn scope(conn: &mut PgConnection, id: Uuid) -> Result<Option<Scope>, sqlx::Error> {
        package_scope(conn, Some(id)).await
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
        Ok(HashMap::from([
            (
                "appointment_id",
                appointment_choices(&mut *conn, &viewable(access, SCREEN)).await?,
            ),
            ("kit_id", kit_choices(&mut *conn).await?),
            ("package_template_id", kit_list_choices(conn).await?),
        ]))
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT name, appointment_id::text AS "appointment_id!", notes
                 FROM packages WHERE pkid = $1 AND archived_at IS NULL"#,
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.name.clone(),
            values: HashMap::from([
                ("appointment_id".into(), r.appointment_id),
                ("name".into(), r.name),
                ("kit_id".into(), String::new()),
                ("package_template_id".into(), String::new()),
                ("notes".into(), r.notes),
            ]),
        }))
    }

    /// Makes the package, then copies a kit list into its needs, and books a kit: the crate
    /// and everything in it now go in (the trigger refuses any that isn't Ready).
    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        let id = sqlx::query_scalar!(
            "INSERT INTO packages (calendar_id, appointment_id, name, notes, period, appointment_live)
             SELECT a.calendar_id, a.pkid, $2, $3, a.period, a.is_live
               FROM appointments a WHERE a.pkid = $1
             RETURNING pkid",
            input.id("appointment_id"),
            input.text("name"),
            input.text("notes"),
        )
        .fetch_one(&mut *conn)
        .await?;
        let kit = match input.id("kit_id") {
            Some(kit_id) => Some(
                sqlx::query!(
                    "SELECT pkid, container_id, package_template_id FROM kits
                      WHERE pkid = $1 AND archived_at IS NULL",
                    kit_id
                )
                .fetch_one(&mut *conn)
                .await?,
            ),
            None => None,
        };
        let template = input
            .id("package_template_id")
            .or(kit.as_ref().map(|k| k.package_template_id));
        if let Some(template) = template {
            sqlx::query!(
                "INSERT INTO package_needs (calendar_id, package_id, model_id, quantity)
                 SELECT p.calendar_id, p.pkid, l.model_id, l.quantity
                   FROM packages p, package_template_items l
                  WHERE p.pkid = $1 AND l.package_template_id = $2 AND l.archived_at IS NULL",
                id,
                template
            )
            .execute(&mut *conn)
            .await?;
        }
        if let Some(kit) = kit {
            sqlx::query!(
                "INSERT INTO kit_bookings (calendar_id, package_id, kit_id)
                 SELECT calendar_id, pkid, $2 FROM packages WHERE pkid = $1",
                id,
                kit.pkid
            )
            .execute(&mut *conn)
            .await?;
            // A piece that isn't Ready is refused by the trigger, in words, and nothing is saved.
            insert_tree(&mut *conn, id, kit.container_id).await?;
        }
        Ok(id)
    }

    /// Moving it to another appointment moves its gear's booking with it; the calendar never
    /// changes, and a clash with the gear's other packages is refused.
    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE packages p
                SET appointment_id = a.pkid, period = a.period, appointment_live = a.is_live,
                    name = $3, notes = $4
               FROM appointments a
              WHERE p.pkid = $1 AND p.archived_at IS NULL AND a.pkid = $2",
            id,
            input.id("appointment_id"),
            input.text("name"),
            input.text("notes"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    async fn archive(conn: &mut PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
        let done = sqlx::query!(
            "UPDATE packages SET archived_at = now() WHERE pkid = $1 AND archived_at IS NULL",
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
            "SELECT notes FROM packages WHERE pkid = $1 AND archived_at IS NULL FOR UPDATE",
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
            sqlx::query!("UPDATE packages SET notes = $2 WHERE pkid = $1", id, text)
                .execute(conn)
                .await?;
        }
        Ok(())
    }

    async fn page(ctx: PageContext<'_>) -> Result<Response, AppError> {
        let mut conn = ctx.pool.acquire().await?;
        let zone = ctx.signed_in.user.time_zone.as_str();
        let c = contents(&mut conn, ctx.id, zone).await?;
        let access = &ctx.signed_in.access;
        render(PackagePage {
            title: ctx.record.title,
            path: Self::PATH,
            id: ctx.id,
            has_diagram: ctx.form.has_diagram(),
            form: ctx.form,
            notice: ctx.notice,
            csrf_token: ctx.csrf_token.to_string(),
            appointment_id: c.appointment_id,
            appointment: c.appointment,
            calendar: c.calendar,
            when: c.when,
            your_zone: zone.to_string(),
            kit: c.kit,
            needs: c.needs,
            items: c.items,
            supplies: c.supplies,
            sees_equipment: access.allows(Screen::Equipment, Permission::View, Scope::Company),
            can_add: access.allows(SCREEN, Permission::Insert, ctx.scope),
            can_modify: access.allows(SCREEN, Permission::Modify, ctx.scope),
            can_remove: access.allows(SCREEN, Permission::Delete, ctx.scope),
        })
    }
}

/// The printable checklist: what the package needs, each piece with a box to tick, and the
/// supplies.
async fn checklist(
    State(state): State<AppState>,
    signed_in: SignedIn,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let scope = crud::stored_scope::<Packages>(&state.pool, id).await?;
    if !write::allowed(&signed_in.access, need(Permission::View, scope)) {
        return Err(AppError::Forbidden);
    }
    let mut conn = state.pool.acquire().await?;
    let zone = signed_in.user.time_zone.as_str();
    let title = sqlx::query_scalar!("SELECT name FROM packages WHERE pkid = $1", id)
        .fetch_one(&mut *conn)
        .await?;
    let c = contents(&mut conn, id, zone).await?;
    render(ChecklistPage {
        title,
        path: Packages::PATH,
        id,
        appointment: c.appointment,
        when: c.when,
        your_zone: zone.to_string(),
        needs: c.needs,
        items: c.items,
        supplies: c.supplies,
    })
}

#[derive(Debug, Deserialize)]
pub struct TagForm {
    pub csrf_token: String,
    #[serde(default)]
    pub asset_tag: String,
}

#[derive(Debug, Deserialize)]
pub struct RowForm {
    pub csrf_token: String,
    pub row_id: Uuid,
}

#[derive(Debug, Deserialize)]
pub struct CheckInForm {
    pub csrf_token: String,
    #[serde(default)]
    pub asset_tag: String,
    pub outcome: String,
    #[serde(default)]
    pub issue: String,
}

/// The access check and audit transaction every package action starts with.
async fn begin(
    state: &AppState,
    signed_in: &SignedIn,
    session: &Session,
    meta: &RequestMeta,
    id: Uuid,
    csrf_token: &str,
    permission: Permission,
) -> Result<sqlx::Transaction<'static, Postgres>, AppError> {
    let scope = crud::stored_scope::<Packages>(&state.pool, id).await?;
    write::begin(
        &state.pool,
        signed_in,
        session,
        meta,
        csrf_token,
        need(permission, scope),
    )
    .await
}

/// Adds the piece with the typed or scanned asset tag, and everything inside it now.
async fn add_item(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    Form(form): Form<TagForm>,
) -> Result<Response, AppError> {
    let mut tx = begin(
        &state,
        &signed_in,
        &session,
        &meta,
        id,
        &form.csrf_token,
        Permission::Insert,
    )
    .await?;
    let outcome = async {
        match item_by_tag(&mut tx, &form.asset_tag).await? {
            Some(item) => pack_tree(&mut tx, id, item).await,
            None => Ok(Err(no_such_tag(&form.asset_tag))),
        }
    }
    .await;
    finish::<Packages>(&state.pool, &signed_in, &form.csrf_token, id, tx, outcome).await
}

fn no_such_tag(tag: &str) -> String {
    format!("No piece in use has the asset tag {}.", tag.trim())
}

/// Ticks a piece as in the crate.
async fn tick_packed(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    Form(form): Form<RowForm>,
) -> Result<Response, AppError> {
    let mut tx = begin(
        &state,
        &signed_in,
        &session,
        &meta,
        id,
        &form.csrf_token,
        Permission::Modify,
    )
    .await?;
    let outcome = sqlx::query!(
        "UPDATE package_items SET packed_at = now()
          WHERE pkid = $1 AND package_id = $2 AND archived_at IS NULL AND packed_at IS NULL",
        form.row_id,
        id
    )
    .execute(&mut *tx)
    .await
    .map(|_| Ok(()));
    finish::<Packages>(&state.pool, &signed_in, &form.csrf_token, id, tx, outcome).await
}

/// Takes a piece out of the package (archives its row), unless it is out on the job.
async fn remove_item(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    Form(form): Form<RowForm>,
) -> Result<Response, AppError> {
    let mut tx = begin(
        &state,
        &signed_in,
        &session,
        &meta,
        id,
        &form.csrf_token,
        Permission::Delete,
    )
    .await?;
    let outcome = async {
        let done = sqlx::query!(
            "UPDATE package_items SET archived_at = now()
              WHERE pkid = $1 AND package_id = $2 AND archived_at IS NULL
                AND (checked_out_at IS NULL OR checked_in_at IS NOT NULL)",
            form.row_id,
            id
        )
        .execute(&mut *tx)
        .await?;
        Ok(if done.rows_affected() == 1 {
            Ok(())
        } else {
            Err("That piece is out on the job: check it in first.".to_string())
        })
    }
    .await;
    finish::<Packages>(&state.pool, &signed_in, &form.csrf_token, id, tx, outcome).await
}

/// A packed row a scan covers, locked, with its piece's workflow.
struct Scanned {
    row_id: Uuid,
    item_id: Uuid,
    label: String,
    state: String,
    packed: bool,
    at: workflow::At,
}

/// The rows of this package a scan covers: the scanned piece and everything inside it now (or
/// every row, with no tag), still `out` = false (waiting to go out) or true (out, not back).
async fn scanned(
    conn: &mut PgConnection,
    package_id: Uuid,
    item_id: Option<Uuid>,
    out: bool,
) -> Result<Vec<Scanned>, sqlx::Error> {
    Ok(sqlx::query!(
        r#"WITH RECURSIVE tree AS (
               SELECT $2::uuid AS item_id
               UNION ALL
               SELECT c.item_id FROM equipment_contents c JOIN tree t ON c.container_id = t.item_id
                WHERE c.removed_at IS NULL)
           SELECT pi.pkid, pi.item_id, m.name || ' #' || i.asset_tag AS "label!",
                  coalesce(su.label, ws.label) AS "state!", pi.packed_at IS NOT NULL AS "packed!",
                  i.workflow_id, i.state_id
             FROM package_items pi
             JOIN equipment_items i ON i.pkid = pi.item_id
             JOIN equipment_models m ON m.pkid = i.model_id
             JOIN workflow_state_usage su ON su.workflow_id = i.workflow_id AND su.state_id = i.state_id
             JOIN workflow_states ws ON ws.pkid = i.state_id
            WHERE pi.package_id = $1 AND pi.archived_at IS NULL AND pi.checked_in_at IS NULL
              AND (pi.checked_out_at IS NOT NULL) = $3
              AND ($2::uuid IS NULL OR pi.item_id IN (SELECT item_id FROM tree))
            ORDER BY i.nest_rank, i.asset_tag
            FOR UPDATE OF pi, i"#,
        package_id,
        item_id,
        out
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|r| Scanned {
        row_id: r.pkid,
        item_id: r.item_id,
        label: r.label,
        state: r.state,
        packed: r.packed,
        at: workflow::At {
            workflow_id: r.workflow_id,
            state_id: r.state_id,
        },
    })
    .collect())
}

/// The piece a scan names, or every row when the tag is left empty.
async fn scan_target(
    conn: &mut PgConnection,
    tag: &str,
) -> Result<Result<Option<Uuid>, String>, sqlx::Error> {
    if tag.trim().is_empty() {
        return Ok(Ok(None));
    }
    Ok(match item_by_tag(conn, tag).await? {
        Some(item) => Ok(Some(item)),
        None => Err(no_such_tag(tag)),
    })
}

/// Steps one scanned piece to `to` along its workflow, or says why it can't.
async fn step_piece(
    conn: &mut PgConnection,
    piece: &Scanned,
    to: Uuid,
    why: &str,
) -> Result<Result<(), String>, sqlx::Error> {
    match workflow::check_step(&mut *conn, &piece.at, to).await {
        Ok(()) => {}
        Err(workflow::Error::Refused(_)) => {
            return Ok(Err(format!(
                "{} is {}, so it can't {why}.",
                piece.label, piece.state
            )))
        }
        Err(err) => return Err(crate::planning::database_error(err)),
    }
    sqlx::query!(
        "UPDATE equipment_items SET state_id = $2 WHERE pkid = $1",
        piece.item_id,
        to
    )
    .execute(conn)
    .await?;
    Ok(Ok(()))
}

/// Scans pieces out for the job: the one scanned and everything in it, or every packed piece
/// still here when no tag is given. Each must be ticked packed and Ready; each goes to Out on
/// a job. One that can't go stops the whole scan, with its name.
async fn check_out(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    Form(form): Form<TagForm>,
) -> Result<Response, AppError> {
    let mut tx = begin(
        &state,
        &signed_in,
        &session,
        &meta,
        id,
        &form.csrf_token,
        Permission::Modify,
    )
    .await?;
    let outcome = async {
        let target = match scan_target(&mut tx, &form.asset_tag).await? {
            Ok(target) => target,
            Err(message) => return Ok(Err(message)),
        };
        let pieces = scanned(&mut tx, id, target, false).await?;
        if pieces.is_empty() {
            return Ok(Err(
                "Nothing here is waiting to go out: is it in this package, and not out already?"
                    .to_string(),
            ));
        }
        let in_use = state_id(&mut tx, "in_use").await?;
        for piece in &pieces {
            if !piece.packed {
                return Ok(Err(format!(
                    "{} isn't ticked as packed yet. Tick it, then check it out.",
                    piece.label
                )));
            }
            if let Err(message) = step_piece(&mut tx, piece, in_use, "go out").await? {
                return Ok(Err(message));
            }
            sqlx::query!(
                "UPDATE package_items SET checked_out_at = now() WHERE pkid = $1",
                piece.row_id
            )
            .execute(&mut *tx)
            .await?;
        }
        Ok(Ok(()))
    }
    .await;
    finish::<Packages>(&state.pool, &signed_in, &form.csrf_token, id, tx, outcome).await
}

/// How a piece can come back, as the gear workflow's states.
pub const OUTCOMES: [(&str, &str); 4] = [
    ("ready", "All good"),
    ("needs_cleaning", "Needs cleaning"),
    ("needs_restock", "Needs restocking"),
    ("damaged", "Damaged"),
];

/// Scans pieces back in after the job, each to the chosen state. A note on what is wrong is
/// filed as a wear or damage report on the scanned piece.
async fn check_in(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    Form(form): Form<CheckInForm>,
) -> Result<Response, AppError> {
    let mut tx = begin(
        &state,
        &signed_in,
        &session,
        &meta,
        id,
        &form.csrf_token,
        Permission::Modify,
    )
    .await?;
    let outcome = async {
        let Some((code, _)) = OUTCOMES.iter().find(|(code, _)| *code == form.outcome) else {
            return Ok(Err("Pick how it came back.".to_string()));
        };
        let target = match scan_target(&mut tx, &form.asset_tag).await? {
            Ok(target) => target,
            Err(message) => return Ok(Err(message)),
        };
        let issue = form.issue.trim();
        if !issue.is_empty() && target.is_none() {
            return Ok(Err(
                "Scan the piece the damage note is about, so it is filed on that piece."
                    .to_string(),
            ));
        }
        let pieces = scanned(&mut tx, id, target, true).await?;
        if pieces.is_empty() {
            return Ok(Err(
                "Nothing here is waiting to come back: was it checked out from this package?"
                    .to_string(),
            ));
        }
        let to = state_id(&mut tx, code).await?;
        for piece in &pieces {
            if let Err(message) = step_piece(&mut tx, piece, to, "come back that way").await? {
                return Ok(Err(message));
            }
            sqlx::query!(
                "UPDATE package_items SET checked_in_at = now() WHERE pkid = $1",
                piece.row_id
            )
            .execute(&mut *tx)
            .await?;
        }
        if let (false, Some(item)) = (issue.is_empty(), target) {
            sqlx::query!(
                "INSERT INTO equipment_issues (item_id, description) VALUES ($1, $2)",
                item,
                issue
            )
            .execute(&mut *tx)
            .await?;
        }
        Ok(Ok(()))
    }
    .await;
    finish::<Packages>(&state.pool, &signed_in, &form.csrf_token, id, tx, outcome).await
}

// ===== What a package needs =====

pub struct PackageNeeds;

/// The list columns every package line starts with.
macro_rules! package_columns {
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
                key: "package",
                label: "Package",
                sql: "p.name",
                kind: Kind::Text,
                shown: true,
            },
        ]
    };
}

/// The joins every package line's list starts with, after its own table `x`.
macro_rules! package_from {
    ($table:literal) => {
        concat!(
            $table,
            " x
           JOIN packages p ON p.pkid = x.package_id
           JOIN appointments a ON a.pkid = p.appointment_id
           JOIN videos v ON v.pkid = a.video_id
           JOIN series s ON s.pkid = v.series_id
           JOIN calendars c ON c.pkid = p.calendar_id
           JOIN equipment_models m ON m.pkid = x.model_id"
        )
    };
}

const PACKAGE_LIVE: &str = "x.archived_at IS NULL AND p.archived_at IS NULL
    AND a.archived_at IS NULL AND v.archived_at IS NULL AND s.archived_at IS NULL
    AND c.archived_at IS NULL";

static NEED_COLUMNS: [Column; 6] = {
    let [cal, appt, starts, package] = package_columns!();
    [
        cal,
        appt,
        starts,
        package,
        Column {
            key: "model",
            label: "Model",
            sql: "m.name",
            kind: Kind::Text,
            shown: true,
        },
        Column {
            key: "quantity",
            label: "How many",
            sql: "x.quantity",
            kind: Kind::Int,
            shown: true,
        },
    ]
};

static NEED_DEF: ListDef = ListDef {
    code: "package_needs",
    title: "Package needs",
    from: package_from!("package_needs"),
    id: "x.pkid",
    live: Some(PACKAGE_LIVE),
    columns: &NEED_COLUMNS,
    sort: &[("starts_at", false), ("package", false), ("model", false)],
};

static LINE_FIELDS: [Field; 3] = [
    Field {
        name: "package_id",
        label: "Package",
        kind: FieldKind::Choice,
        required: true,
        help: "",
    },
    Field {
        name: "model_id",
        label: "Model",
        kind: FieldKind::Choice,
        required: true,
        help: "",
    },
    Field {
        name: "quantity",
        label: "How many",
        kind: FieldKind::Int,
        required: true,
        help: "",
    },
];

/// The parts a package line's Resource shares: scope through its package, and choices.
macro_rules! package_line {
    ($table:literal, $tagged:expr) => {
        fn need(permission: Permission, scope: Scope) -> Need {
            need(permission, scope)
        }

        async fn scope(conn: &mut PgConnection, id: Uuid) -> Result<Option<Scope>, sqlx::Error> {
            let package = sqlx::query_scalar!(
                "SELECT package_id FROM " + $table + " WHERE pkid = $1 AND archived_at IS NULL",
                id
            )
            .fetch_optional(&mut *conn)
            .await?;
            package_scope(conn, package).await
        }

        async fn insert_scope(
            conn: &mut PgConnection,
            input: &Input,
        ) -> Result<Option<Scope>, sqlx::Error> {
            package_scope(conn, input.id("package_id")).await
        }

        async fn choices(
            conn: &mut PgConnection,
            access: &Access,
        ) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
            Ok(HashMap::from([
                (
                    "package_id",
                    package_choices(&mut *conn, &viewable(access, SCREEN)).await?,
                ),
                ("model_id", model_choices(conn, $tagged).await?),
            ]))
        }

        async fn new_values(
            _conn: &mut PgConnection,
            _signed_in: &SignedIn,
        ) -> Result<HashMap<String, String>, sqlx::Error> {
            Ok(HashMap::from([("quantity".into(), "1".into())]))
        }

        async fn load(
            conn: &mut PgConnection,
            id: Uuid,
            _zone: &str,
        ) -> Result<Option<Record>, sqlx::Error> {
            let row = sqlx::query!(
                r#"SELECT p.name || ': ' || m.name AS "title!",
                          x.package_id::text AS "package_id!", x.model_id::text AS "model_id!",
                          x.quantity::text AS "quantity!"
                     FROM "# + $table + r#" x
                     JOIN packages p ON p.pkid = x.package_id
                     JOIN equipment_models m ON m.pkid = x.model_id
                    WHERE x.pkid = $1 AND x.archived_at IS NULL"#,
                id
            )
            .fetch_optional(conn)
            .await?;
            Ok(row.map(|r| Record {
                title: r.title,
                values: HashMap::from([
                    ("package_id".into(), r.package_id),
                    ("model_id".into(), r.model_id),
                    ("quantity".into(), r.quantity),
                ]),
            }))
        }

        async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
            sqlx::query_scalar!(
                "INSERT INTO " + $table + " (calendar_id, package_id, model_id, quantity)
                 SELECT calendar_id, pkid, $2, $3 FROM packages WHERE pkid = $1
                 RETURNING pkid",
                input.id("package_id"),
                input.id("model_id"),
                input.int("quantity"),
            )
            .fetch_one(conn)
            .await
        }

        /// The package can change only within the same calendar (both scopes are checked).
        async fn update(
            conn: &mut PgConnection,
            id: Uuid,
            input: &Input,
        ) -> Result<(), sqlx::Error> {
            sqlx::query!(
                "UPDATE " + $table + " SET model_id = $2, quantity = $3
                  WHERE pkid = $1 AND archived_at IS NULL",
                id,
                input.id("model_id"),
                input.int("quantity"),
            )
            .execute(conn)
            .await?;
            Ok(())
        }

        async fn archive(conn: &mut PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
            let done = sqlx::query!(
                "UPDATE " + $table + " SET archived_at = now()
                  WHERE pkid = $1 AND archived_at IS NULL",
                id
            )
            .execute(conn)
            .await?;
            Ok(done.rows_affected() == 1)
        }

        fn explain(constraint: &str) -> Option<&'static str> {
            explain(constraint)
        }
    };
}

impl ListResource for PackageNeeds {
    const PATH: &'static str = "/package-needs";
    const DEF: &'static ListDef = &NEED_DEF;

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

impl Resource for PackageNeeds {
    const NOUN: &'static str = "package need";
    const FIELDS: &'static [Field] = &LINE_FIELDS;
    const ARCHIVE: Option<&'static str> = Some("No longer needed");

    package_line!("package_needs", None);
}

// ===== Supplies =====

pub struct PackageSupplies;

static SUPPLY_COLUMNS: [Column; 6] = {
    let [cal, appt, starts, package] = package_columns!();
    [
        cal,
        appt,
        starts,
        package,
        Column {
            key: "model",
            label: "Supply",
            sql: "m.name",
            kind: Kind::Text,
            shown: true,
        },
        Column {
            key: "quantity",
            label: "How many",
            sql: "x.quantity",
            kind: Kind::Int,
            shown: true,
        },
    ]
};

static SUPPLY_DEF: ListDef = ListDef {
    code: "package_supplies",
    title: "Packed supplies",
    from: package_from!("package_supplies"),
    id: "x.pkid",
    live: Some(PACKAGE_LIVE),
    columns: &SUPPLY_COLUMNS,
    sort: &[("starts_at", false), ("package", false), ("model", false)],
};

impl ListResource for PackageSupplies {
    const PATH: &'static str = "/package-supplies";
    const DEF: &'static ListDef = &SUPPLY_DEF;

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

impl Resource for PackageSupplies {
    const NOUN: &'static str = "packed supply";
    const FIELDS: &'static [Field] = &LINE_FIELDS;
    const ARCHIVE: Option<&'static str> = Some("Take out");

    package_line!("package_supplies", Some(false));
}

// ===== Packed gear, across packages =====

pub struct PackedItems;

static PACKED_COLUMNS: [Column; 10] = {
    let [cal, appt, starts, package] = package_columns!();
    [
        cal,
        appt,
        starts,
        package,
        Column {
            key: "asset_tag",
            label: "Tag",
            sql: "i.asset_tag",
            kind: Kind::Int,
            shown: true,
        },
        Column {
            key: "model",
            label: "Model",
            sql: "m.name",
            kind: Kind::Text,
            shown: true,
        },
        Column {
            key: "packed",
            label: "Packed",
            sql: "x.packed_at IS NOT NULL",
            kind: Kind::Bool,
            shown: true,
        },
        Column {
            key: "out",
            label: "Out",
            sql: "x.checked_out_at",
            kind: Kind::Time,
            shown: true,
        },
        Column {
            key: "back",
            label: "Back",
            sql: "x.checked_in_at",
            kind: Kind::Time,
            shown: true,
        },
        Column {
            key: "missing",
            label: "Not back after the shoot",
            sql: "(x.checked_out_at IS NOT NULL AND x.checked_in_at IS NULL AND a.ends_at < now())",
            kind: Kind::Bool,
            shown: false,
        },
    ]
};

static PACKED_DEF: ListDef = ListDef {
    code: "package_items",
    title: "Packed gear",
    from: "package_items x
           JOIN packages p ON p.pkid = x.package_id
           JOIN appointments a ON a.pkid = p.appointment_id
           JOIN videos v ON v.pkid = a.video_id
           JOIN series s ON s.pkid = v.series_id
           JOIN calendars c ON c.pkid = p.calendar_id
           JOIN equipment_items i ON i.pkid = x.item_id
           JOIN equipment_models m ON m.pkid = i.model_id",
    id: "x.pkid",
    live: Some(PACKAGE_LIVE),
    columns: &PACKED_COLUMNS,
    sort: &[
        ("starts_at", false),
        ("package", false),
        ("asset_tag", false),
    ],
};

impl ListResource for PackedItems {
    const PATH: &'static str = "/packed-items";
    const DEF: &'static ListDef = &PACKED_DEF;

    fn can_view(access: &Access) -> bool {
        can_open(access, SCREEN)
    }

    fn restrict(access: &Access, qb: &mut QueryBuilder<Postgres>) {
        viewable(access, SCREEN).restrict("p.calendar_id", qb);
    }
}

/// A packed row's link: its package's page.
async fn packed_item(
    State(state): State<AppState>,
    signed_in: SignedIn,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let package = sqlx::query_scalar!(
        "SELECT package_id FROM package_items WHERE pkid = $1 AND archived_at IS NULL",
        id
    )
    .fetch_optional(&state.pool)
    .await?
    .ok_or(AppError::NotFound)?;
    let scope = crud::stored_scope::<Packages>(&state.pool, package).await?;
    if !write::allowed(&signed_in.access, need(Permission::View, scope)) {
        return Err(AppError::Forbidden);
    }
    Ok(Redirect::to(&format!("{}/{package}", Packages::PATH)).into_response())
}
