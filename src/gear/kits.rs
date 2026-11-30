//! The Kits screen (company-wide): kit lists (package templates: models and how many for a
//! kind of job, never serial numbers) and kits (real crates that keep their gear between jobs
//! and name the kit list they should hold). A kit's page checks what is in the crate now
//! against its list. Booking a kit for a shoot is done on the Packing screen.

use std::collections::HashMap;

use askama::Template;
use axum::response::Response;
use sqlx::PgConnection;
use uuid::Uuid;

use super::{equipment::explain, model_choices};
use crate::{
    access::{Access, Permission, Scope, Screen},
    crud::{
        form::{Choice, Field, FieldKind, FormView, Input},
        list::{Column, Kind, ListDef},
        macros::{archive_row, markdown_fields},
        write::Need,
        ListResource, PageContext, Record, Resource,
    },
    error::{render, AppError},
    planning::choice,
    shoots::company,
};

const SCREEN: Screen = Screen::Kits;

fn need(permission: Permission, scope: Scope) -> Need {
    Need::Screen(SCREEN, permission, scope)
}

/// The live kit lists, by name.
pub async fn kit_list_choices(conn: &mut PgConnection) -> Result<Vec<Choice>, sqlx::Error> {
    Ok(sqlx::query!(
        "SELECT pkid, name FROM package_templates WHERE archived_at IS NULL ORDER BY lower(name)"
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|t| choice(t.pkid, t.name))
    .collect())
}

/// The live kits, by name, with the asset tag of their crate.
pub async fn kit_choices(conn: &mut PgConnection) -> Result<Vec<Choice>, sqlx::Error> {
    Ok(sqlx::query!(
        r#"SELECT k.pkid, k.name || ' (crate #' || i.asset_tag || ')' AS "label!"
             FROM kits k JOIN equipment_items i ON i.pkid = k.container_id
            WHERE k.archived_at IS NULL
            ORDER BY lower(k.name)"#
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|k| choice(k.pkid, k.label))
    .collect())
}

// ===== Kit lists =====

pub struct KitLists;

static LIST_COLUMNS: [Column; 2] = [
    Column {
        key: "name",
        label: "Kit list",
        sql: "x.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "lines",
        label: "Lines",
        sql: "(SELECT count(*) FROM package_template_items l
                WHERE l.package_template_id = x.pkid AND l.archived_at IS NULL)",
        kind: Kind::Int,
        shown: true,
    },
];

static LIST_DEF: ListDef = ListDef {
    code: "package_templates",
    title: "Kit lists",
    from: "package_templates x",
    id: "x.pkid",
    live: Some("x.archived_at IS NULL"),
    columns: &LIST_COLUMNS,
    sort: &[("name", false)],
};

static LIST_FIELDS: [Field; 2] = [
    Field {
        name: "name",
        label: "Name",
        kind: FieldKind::Text(200),
        required: true,
        help: "A kind of job, such as Interview kit or Run-and-gun.",
    },
    Field {
        name: "notes",
        label: "Notes",
        kind: FieldKind::Markdown,
        required: false,
        help: "Markdown.",
    },
];

/// One line of a kit list, or of a kit's check.
struct Line {
    pkid: Uuid,
    model: String,
    quantity: i32,
    have: i64,
}

#[derive(Template)]
#[template(path = "gear/kit_list.html")]
struct KitListPage {
    title: String,
    path: &'static str,
    id: Uuid,
    form: FormView,
    has_diagram: bool,
    notice: Option<&'static str>,
    csrf_token: String,
    lines: Vec<Line>,
    kits: Vec<(Uuid, String)>,
    can_archive: bool,
}

impl ListResource for KitLists {
    const PATH: &'static str = "/kit-lists";
    const DEF: &'static ListDef = &LIST_DEF;

    fn can_view(access: &Access) -> bool {
        company(access, SCREEN, Permission::View)
    }

    fn can_insert(access: &Access) -> bool {
        company(access, SCREEN, Permission::Insert)
    }
}

impl Resource for KitLists {
    const NOUN: &'static str = "kit list";
    const FIELDS: &'static [Field] = &LIST_FIELDS;

    fn need(permission: Permission, scope: Scope) -> Need {
        need(permission, scope)
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            "SELECT name, notes FROM package_templates WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.name.clone(),
            values: HashMap::from([("name".into(), r.name), ("notes".into(), r.notes)]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar!(
            "INSERT INTO package_templates (name, notes) VALUES ($1, $2) RETURNING pkid",
            input.text("name"),
            input.text("notes"),
        )
        .fetch_one(conn)
        .await
    }

    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE package_templates SET name = $2, notes = $3
              WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.text("name"),
            input.text("notes"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    // Packages already packed from it keep their copied needs; kits naming it keep the link.
    archive_row!("package_templates");

    fn explain(constraint: &str) -> Option<&'static str> {
        explain(constraint)
    }

    markdown_fields!("package_templates", "notes");

    async fn page(ctx: PageContext<'_>) -> Result<Response, AppError> {
        let mut conn = ctx.pool.acquire().await?;
        let lines = sqlx::query!(
            "SELECT l.pkid, m.name, l.quantity FROM package_template_items l
               JOIN equipment_models m ON m.pkid = l.model_id
              WHERE l.package_template_id = $1 AND l.archived_at IS NULL
              ORDER BY m.nest_rank, lower(m.name)",
            ctx.id
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|l| Line {
            pkid: l.pkid,
            model: l.name,
            quantity: l.quantity,
            have: 0,
        })
        .collect();
        let kits = sqlx::query!(
            "SELECT pkid, name FROM kits WHERE package_template_id = $1 AND archived_at IS NULL
              ORDER BY lower(name)",
            ctx.id
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|k| (k.pkid, k.name))
        .collect();
        render(KitListPage {
            title: ctx.record.title,
            path: Self::PATH,
            id: ctx.id,
            has_diagram: ctx.form.has_diagram(),
            form: ctx.form,
            notice: ctx.notice,
            csrf_token: ctx.csrf_token.to_string(),
            lines,
            kits,
            can_archive: ctx
                .signed_in
                .access
                .allows(SCREEN, Permission::Delete, ctx.scope),
        })
    }
}

// ===== Kit list lines =====

pub struct KitListLines;

static LINE_COLUMNS: [Column; 3] = [
    Column {
        key: "kit_list",
        label: "Kit list",
        sql: "t.name",
        kind: Kind::Text,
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
        key: "quantity",
        label: "How many",
        sql: "x.quantity",
        kind: Kind::Int,
        shown: true,
    },
];

static LINE_DEF: ListDef = ListDef {
    code: "package_template_items",
    title: "Kit list lines",
    from: "package_template_items x
           JOIN package_templates t ON t.pkid = x.package_template_id
           JOIN equipment_models m ON m.pkid = x.model_id",
    id: "x.pkid",
    live: Some("x.archived_at IS NULL AND t.archived_at IS NULL"),
    columns: &LINE_COLUMNS,
    sort: &[("kit_list", false), ("model", false)],
};

static LINE_FIELDS: [Field; 3] = [
    Field {
        name: "package_template_id",
        label: "Kit list",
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

impl ListResource for KitListLines {
    const PATH: &'static str = "/kit-list-items";
    const DEF: &'static ListDef = &LINE_DEF;

    fn can_view(access: &Access) -> bool {
        company(access, SCREEN, Permission::View)
    }

    fn can_insert(access: &Access) -> bool {
        company(access, SCREEN, Permission::Insert)
    }
}

impl Resource for KitListLines {
    const NOUN: &'static str = "kit list line";
    const FIELDS: &'static [Field] = &LINE_FIELDS;
    const ARCHIVE: Option<&'static str> = Some("Take off the list");

    fn need(permission: Permission, scope: Scope) -> Need {
        need(permission, scope)
    }

    async fn choices(
        conn: &mut PgConnection,
        _access: &Access,
    ) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
        Ok(HashMap::from([
            ("package_template_id", kit_list_choices(&mut *conn).await?),
            ("model_id", model_choices(conn, None).await?),
        ]))
    }

    async fn new_values(
        _conn: &mut PgConnection,
        _signed_in: &crate::auth::SignedIn,
    ) -> Result<HashMap<String, String>, sqlx::Error> {
        Ok(HashMap::from([("quantity".into(), "1".into())]))
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT t.name || ': ' || m.name AS "title!",
                      x.package_template_id::text AS "package_template_id!",
                      x.model_id::text AS "model_id!", x.quantity::text AS "quantity!"
                 FROM package_template_items x
                 JOIN package_templates t ON t.pkid = x.package_template_id
                 JOIN equipment_models m ON m.pkid = x.model_id
                WHERE x.pkid = $1 AND x.archived_at IS NULL"#,
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.title,
            values: HashMap::from([
                ("package_template_id".into(), r.package_template_id),
                ("model_id".into(), r.model_id),
                ("quantity".into(), r.quantity),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar!(
            "INSERT INTO package_template_items (package_template_id, model_id, quantity)
             VALUES ($1, $2, $3) RETURNING pkid",
            input.id("package_template_id"),
            input.id("model_id"),
            input.int("quantity"),
        )
        .fetch_one(conn)
        .await
    }

    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE package_template_items SET package_template_id = $2, model_id = $3, quantity = $4
              WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.id("package_template_id"),
            input.id("model_id"),
            input.int("quantity"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    archive_row!("package_template_items");

    fn explain(constraint: &str) -> Option<&'static str> {
        explain(constraint)
    }
}

// ===== Kits =====

pub struct Kits;

static KIT_COLUMNS: [Column; 4] = [
    Column {
        key: "name",
        label: "Kit",
        sql: "x.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "crate",
        label: "Crate tag",
        sql: "i.asset_tag",
        kind: Kind::Int,
        shown: true,
    },
    Column {
        key: "kit_list",
        label: "Kit list",
        sql: "t.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "location",
        label: "Kept at",
        sql: "w.location",
        kind: Kind::Text,
        shown: true,
    },
];

static KIT_DEF: ListDef = ListDef {
    code: "kits",
    title: "Kits",
    from: "kits x
           JOIN equipment_items i ON i.pkid = x.container_id
           JOIN package_templates t ON t.pkid = x.package_template_id
           LEFT JOIN equipment_whereabouts w ON w.item_id = i.pkid",
    id: "x.pkid",
    live: Some("x.archived_at IS NULL"),
    columns: &KIT_COLUMNS,
    sort: &[("name", false)],
};

static KIT_FIELDS: [Field; 4] = [
    Field {
        name: "name",
        label: "Name",
        kind: FieldKind::Text(200),
        required: true,
        help: "Such as Interview kit A.",
    },
    Field {
        name: "container_id",
        label: "Crate",
        kind: FieldKind::Choice,
        required: true,
        help: "The tagged crate or case that holds it. What is in the kit is whatever is inside \
               it now (put pieces in on their Equipment pages).",
    },
    Field {
        name: "package_template_id",
        label: "Kit list",
        kind: FieldKind::Choice,
        required: true,
        help: "What it should hold.",
    },
    Field {
        name: "notes",
        label: "Notes",
        kind: FieldKind::Markdown,
        required: false,
        help: "Markdown.",
    },
];

#[derive(Template)]
#[template(path = "gear/kit.html")]
struct KitPage {
    title: String,
    path: &'static str,
    id: Uuid,
    form: FormView,
    has_diagram: bool,
    notice: Option<&'static str>,
    csrf_token: String,
    crate_id: Uuid,
    crate_label: String,
    kit_list_id: Uuid,
    kit_list: String,
    lines: Vec<Line>,
    contents: Vec<String>,
    sees_equipment: bool,
    can_archive: bool,
}

impl ListResource for Kits {
    const PATH: &'static str = "/kits";
    const DEF: &'static ListDef = &KIT_DEF;

    fn can_view(access: &Access) -> bool {
        company(access, SCREEN, Permission::View)
    }

    fn can_insert(access: &Access) -> bool {
        company(access, SCREEN, Permission::Insert)
    }
}

impl Resource for Kits {
    const NOUN: &'static str = "kit";
    const FIELDS: &'static [Field] = &KIT_FIELDS;

    fn need(permission: Permission, scope: Scope) -> Need {
        need(permission, scope)
    }

    /// Crates and cases: live pieces of a kind that ranks below gear, so it can hold gear.
    async fn choices(
        conn: &mut PgConnection,
        _access: &Access,
    ) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
        let crates = sqlx::query!(
            r#"SELECT i.pkid, m.name || ' #' || i.asset_tag
                        || coalesce(' (' || i.nickname || ')', '') AS "label!"
                 FROM equipment_items i JOIN equipment_models m ON m.pkid = i.model_id
                WHERE i.archived_at IS NULL
                  AND i.nest_rank < (SELECT nest_rank FROM equipment_kinds WHERE code = 'gear')
                ORDER BY lower(m.name), i.asset_tag"#
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|i| choice(i.pkid, i.label))
        .collect();
        Ok(HashMap::from([
            ("container_id", crates),
            ("package_template_id", kit_list_choices(conn).await?),
        ]))
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT name, container_id::text AS "container_id!",
                      package_template_id::text AS "package_template_id!", notes
                 FROM kits WHERE pkid = $1 AND archived_at IS NULL"#,
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.name.clone(),
            values: HashMap::from([
                ("name".into(), r.name),
                ("container_id".into(), r.container_id),
                ("package_template_id".into(), r.package_template_id),
                ("notes".into(), r.notes),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar!(
            "INSERT INTO kits (name, container_id, package_template_id, notes)
             VALUES ($1, $2, $3, $4) RETURNING pkid",
            input.text("name"),
            input.id("container_id"),
            input.id("package_template_id"),
            input.text("notes"),
        )
        .fetch_one(conn)
        .await
    }

    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE kits SET name = $2, container_id = $3, package_template_id = $4, notes = $5
              WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.text("name"),
            input.id("container_id"),
            input.id("package_template_id"),
            input.text("notes"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    // Its bookings stay as history; the crate and its gear stay where they are.
    archive_row!("kits");

    fn explain(constraint: &str) -> Option<&'static str> {
        explain(constraint)
    }

    markdown_fields!("kits", "notes");

    async fn page(ctx: PageContext<'_>) -> Result<Response, AppError> {
        let mut conn = ctx.pool.acquire().await?;
        let k = sqlx::query!(
            r#"SELECT k.container_id, m.name || ' #' || i.asset_tag AS "crate_label!",
                      k.package_template_id, t.name AS kit_list
                 FROM kits k
                 JOIN equipment_items i ON i.pkid = k.container_id
                 JOIN equipment_models m ON m.pkid = i.model_id
                 JOIN package_templates t ON t.pkid = k.package_template_id
                WHERE k.pkid = $1"#,
            ctx.id
        )
        .fetch_one(&mut *conn)
        .await?;
        // Everything inside the crate now, however deep.
        let contents = sqlx::query!(
            r#"WITH RECURSIVE tree AS (
                   SELECT c.item_id, 1 AS depth FROM equipment_contents c
                    WHERE c.container_id = $1 AND c.removed_at IS NULL
                   UNION ALL
                   SELECT c.item_id, t.depth + 1 FROM equipment_contents c
                     JOIN tree t ON c.container_id = t.item_id
                    WHERE c.removed_at IS NULL)
               SELECT i.model_id, repeat('  ', t.depth - 1) || m.name || ' #' || i.asset_tag
                        || coalesce(' (' || i.nickname || ')', '') AS "label!"
                 FROM tree t
                 JOIN equipment_items i ON i.pkid = t.item_id AND i.archived_at IS NULL
                 JOIN equipment_models m ON m.pkid = i.model_id
                ORDER BY t.depth, lower(m.name), i.asset_tag"#,
            k.container_id
        )
        .fetch_all(&mut *conn)
        .await?;
        let lines = sqlx::query!(
            "SELECT l.pkid, l.model_id, m.name, l.quantity FROM package_template_items l
               JOIN equipment_models m ON m.pkid = l.model_id
              WHERE l.package_template_id = $1 AND l.archived_at IS NULL
              ORDER BY m.nest_rank, lower(m.name)",
            k.package_template_id
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|l| Line {
            pkid: l.pkid,
            model: l.name,
            quantity: l.quantity,
            have: contents.iter().filter(|c| c.model_id == l.model_id).count() as i64,
        })
        .collect();
        let access = &ctx.signed_in.access;
        render(KitPage {
            title: ctx.record.title,
            path: Self::PATH,
            id: ctx.id,
            has_diagram: ctx.form.has_diagram(),
            form: ctx.form,
            notice: ctx.notice,
            csrf_token: ctx.csrf_token.to_string(),
            crate_id: k.container_id,
            crate_label: k.crate_label,
            kit_list_id: k.package_template_id,
            kit_list: k.kit_list,
            lines,
            contents: contents.into_iter().map(|c| c.label).collect(),
            sees_equipment: company(access, Screen::Equipment, Permission::View),
            can_archive: access.allows(SCREEN, Permission::Delete, ctx.scope),
        })
    }
}
