//! The Equipment screen (company-wide): models, storage locations, tagged pieces of gear and
//! their wear and damage reports. A piece's page shows its asset tag, where it is kept (walking
//! up whatever holds it), what it holds, its open reports and where it has been packed, and
//! steps it along the gear workflow.

use std::collections::HashMap;

use askama::Template;
use axum::{
    extract::{DefaultBodyLimit, Multipart, Path, Request, State},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
    Form, Router,
};
use serde::Deserialize;
use sqlx::PgConnection;
use tower_sessions::Session;
use uuid::Uuid;

use super::{finish, item_by_tag, model_choices, KIND};
use crate::{
    access::{Access, Permission, Scope, Screen},
    admin::{INPUT_TIME, SHOW_TIME},
    audit::{self, RequestMeta},
    auth::SignedIn,
    crud::{
        self,
        form::{Choice, Field, FieldKind, FormView, Input},
        list::{Column, Kind, ListDef},
        macros::{archive_row, markdown_fields},
        write::{self, Need},
        ListResource, PageContext, Record, Resource,
    },
    csrf,
    error::{render, AppError},
    files,
    planning::{
        choice, database_error,
        steps::{self, StageView, Stepped},
        workflow_choices,
    },
    shoots::company,
    AppState,
};

const SCREEN: Screen = Screen::Equipment;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            &format!("{}/{{id}}/step", Items::PATH),
            post(steps::step::<Items>),
        )
        .route(&format!("{}/{{id}}/put-in", Items::PATH), post(put_in))
        .route(&format!("{}/{{id}}/take-out", Items::PATH), post(take_out))
        .route(
            &format!("{}/{{id}}/thumbnail", Models::PATH),
            get(model_thumbnail),
        )
        .route(
            &format!("{}/{{id}}/upload", Models::PATH),
            post(upload_thumbnail).layer(DefaultBodyLimit::disable()),
        )
}

/// Where model pictures go on the NAS when a model has none yet (docs/nas-layout.md).
const GEAR_FOLDER: &str = "_company/gear";

/// Saves a picture sent from the browser (a phone photo, usually) on the NAS and makes it the
/// model's thumbnail: next to its current picture, else in `_company/gear`. The old picture
/// stays where it is. Needs Modify on the Equipment screen.
async fn upload_thumbnail(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    form: Multipart,
) -> Result<Response, AppError> {
    let scope = crud::stored_scope::<Models>(&state.pool, id).await?;
    if !signed_in.access.allows(SCREEN, Permission::Modify, scope) {
        return Err(AppError::Forbidden);
    }
    let refuse = |message: String| async {
        let token = csrf::token(&session).await?;
        crud::record_page::<Models>(&state.pool, &signed_in, &token, id, None, Some(message)).await
    };
    let mut conn = state.pool.acquire().await?;
    let Some(root) = files::root(&mut conn).await? else {
        return refuse(
            "No file root is set, so there is nowhere to put the picture. An admin sets it \
             under Settings."
                .into(),
        )
        .await;
    };
    let current = sqlx::query_scalar!(
        "SELECT thumbnail_path FROM equipment_models WHERE pkid = $1",
        id
    )
    .fetch_one(&mut *conn)
    .await?;
    drop(conn);
    let folder = current
        .as_deref()
        .map_or(GEAR_FOLDER, crate::uploads::folder_of)
        .to_string();
    let picture_only = |name: &str| {
        (!crate::uploads::has_extension(name, &crate::uploads::PICTURES)).then(|| {
            "A thumbnail must be a PNG, JPEG, GIF, WebP or AVIF picture. On an iPhone, set \
             Settings > Camera > Formats to Most Compatible, or share the photo as JPEG."
                .to_string()
        })
    };
    let received = match crate::uploads::receive(form, &session, &root.path, picture_only).await? {
        Ok(received) => received,
        Err(message) => return refuse(message).await,
    };
    let name = received.name.clone();
    let path = match received.place(&root.path, &folder, &name).await? {
        Ok(path) => path,
        Err(message) => return refuse(message).await,
    };
    let saved = async {
        let mut tx = audit::begin(&state.pool, Some(signed_in.user.pkid), &meta).await?;
        let done = sqlx::query!(
            "UPDATE equipment_models SET thumbnail_path = $2 WHERE pkid = $1 AND archived_at IS NULL",
            id,
            path
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok::<_, sqlx::Error>(done.rows_affected() == 1)
    }
    .await;
    match saved {
        Ok(true) => {
            Ok(Redirect::to(&format!("{}/{id}?notice=uploaded", Models::PATH)).into_response())
        }
        Ok(false) => {
            crate::uploads::discard_new(&root.path, &path).await;
            Err(AppError::NotFound)
        }
        Err(err) => {
            crate::uploads::discard_new(&root.path, &path).await;
            match write::refusal_message(&err, explain) {
                Some(message) => refuse(message).await,
                None => Err(err.into()),
            }
        }
    }
}

/// Sends a model's thumbnail from the file root, to anyone who can see the Equipment screen.
async fn model_thumbnail(
    State(state): State<AppState>,
    signed_in: SignedIn,
    Path(id): Path<Uuid>,
    request: Request,
) -> Result<Response, AppError> {
    if !can_view(&signed_in.access) {
        return Err(AppError::Forbidden);
    }
    let mut conn = state.pool.acquire().await?;
    let path = sqlx::query_scalar!(
        "SELECT thumbnail_path FROM equipment_models WHERE pkid = $1 AND archived_at IS NULL",
        id
    )
    .fetch_optional(&mut *conn)
    .await?
    .flatten()
    .ok_or(AppError::NotFound)?;
    files::send(&mut conn, &path, request).await
}

/// The typed thumbnail path, made relative to the file root where it can be.
async fn thumbnail_path(
    conn: &mut PgConnection,
    input: &Input,
) -> Result<Option<String>, sqlx::Error> {
    let root = files::root(conn).await?;
    Ok(files::tidy(
        input.opt_text("thumbnail_path"),
        root.as_ref().map(|r| r.path.as_str()),
    ))
}

#[derive(Template)]
#[template(path = "gear/model.html")]
struct ModelPage {
    title: String,
    path: &'static str,
    id: Uuid,
    form: FormView,
    has_diagram: bool,
    has_thumbnail: bool,
    can_upload: bool,
    can_archive: bool,
    notice: Option<&'static str>,
    csrf_token: String,
}

fn need(permission: Permission, scope: Scope) -> Need {
    Need::Screen(SCREEN, permission, scope)
}

fn can_view(access: &Access) -> bool {
    company(access, SCREEN, Permission::View)
}

fn can_insert(access: &Access) -> bool {
    company(access, SCREEN, Permission::Insert)
}

// ===== Models =====

pub struct Models;

static MODEL_COLUMNS: [Column; 3] = [
    Column {
        key: "name",
        label: "Model",
        sql: "x.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "kind",
        label: "Kind",
        sql: "k.label",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "pieces",
        label: "Pieces",
        sql: "(SELECT count(*) FROM equipment_items i
                WHERE i.model_id = x.pkid AND i.archived_at IS NULL)",
        kind: Kind::Int,
        shown: true,
    },
];

static MODEL_DEF: ListDef = ListDef {
    code: "equipment_models",
    title: "Equipment models",
    from: "equipment_models x JOIN equipment_kinds k ON k.pkid = x.kind_id",
    id: "x.pkid",
    live: Some("x.archived_at IS NULL"),
    columns: &MODEL_COLUMNS,
    sort: &[("name", false)],
};

static MODEL_FIELDS: [Field; 4] = [
    Field {
        name: "name",
        label: "Name",
        kind: FieldKind::Text(200),
        required: true,
        help: "Such as Sony FX3, Rode NTG5, or AA battery.",
    },
    Field {
        name: "kind_id",
        label: "Kind",
        kind: FieldKind::Choice,
        required: true,
        help: "Crates hold cases, cases hold gear, gear holds accessories. Consumables are \
               counted, not tagged.",
    },
    Field {
        name: "notes",
        label: "Notes",
        kind: FieldKind::Markdown,
        required: false,
        help: "Markdown: manuals, settings, what to pack with it.",
    },
    Field {
        name: "thumbnail_path",
        label: "Thumbnail (optional)",
        kind: FieldKind::Text(1000),
        required: false,
        help: "A picture in the company file root, such as Gear/fx3.jpg (PNG, JPEG, GIF, WebP \
               or AVIF). A full path inside the root is shortened for you.",
    },
];

impl ListResource for Models {
    const PATH: &'static str = "/equipment-models";
    const DEF: &'static ListDef = &MODEL_DEF;

    fn can_view(access: &Access) -> bool {
        can_view(access)
    }

    fn can_insert(access: &Access) -> bool {
        can_insert(access)
    }
}

impl Resource for Models {
    const NOUN: &'static str = "model";
    const FIELDS: &'static [Field] = &MODEL_FIELDS;

    fn need(permission: Permission, scope: Scope) -> Need {
        need(permission, scope)
    }

    async fn choices(
        conn: &mut PgConnection,
        _access: &Access,
    ) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
        let kinds = sqlx::query!(
            "SELECT pkid, label FROM equipment_kinds WHERE is_active ORDER BY sort_order"
        )
        .fetch_all(conn)
        .await?
        .into_iter()
        .map(|k| choice(k.pkid, k.label))
        .collect();
        Ok(HashMap::from([("kind_id", kinds)]))
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT name, kind_id::text AS "kind_id!", notes,
                      coalesce(thumbnail_path, '') AS "thumbnail_path!"
                 FROM equipment_models
                WHERE pkid = $1 AND archived_at IS NULL"#,
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.name.clone(),
            values: HashMap::from([
                ("name".into(), r.name),
                ("kind_id".into(), r.kind_id),
                ("notes".into(), r.notes),
                ("thumbnail_path".into(), r.thumbnail_path),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        let thumbnail = thumbnail_path(&mut *conn, input).await?;
        sqlx::query_scalar!(
            "INSERT INTO equipment_models (name, kind_id, nest_rank, is_tagged, notes, thumbnail_path)
             SELECT $1, k.pkid, k.nest_rank, k.is_tagged, $3, $4 FROM equipment_kinds k WHERE k.pkid = $2
             RETURNING pkid",
            input.text("name"),
            input.id("kind_id"),
            input.text("notes"),
            thumbnail,
        )
        .fetch_one(conn)
        .await
    }

    /// A new kind carries its rank and tag flag on to every piece and count; the database
    /// refuses it where they no longer fit (a piece holding something of its new rank, or
    /// tagged pieces of a model turned into a consumable).
    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        let thumbnail = thumbnail_path(&mut *conn, input).await?;
        sqlx::query!(
            "UPDATE equipment_models m
                SET name = $2, kind_id = k.pkid, nest_rank = k.nest_rank, is_tagged = k.is_tagged,
                    notes = $4, thumbnail_path = $5
               FROM equipment_kinds k
              WHERE m.pkid = $1 AND m.archived_at IS NULL AND k.pkid = $3",
            id,
            input.text("name"),
            input.id("kind_id"),
            input.text("notes"),
            thumbnail,
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    archive_row!("equipment_models");

    fn explain(constraint: &str) -> Option<&'static str> {
        explain(constraint)
    }

    markdown_fields!("equipment_models", "notes");

    async fn page(ctx: PageContext<'_>) -> Result<Response, AppError> {
        render(ModelPage {
            title: ctx.record.title,
            path: Self::PATH,
            id: ctx.id,
            has_diagram: ctx.form.has_diagram(),
            has_thumbnail: ctx
                .record
                .values
                .get("thumbnail_path")
                .is_some_and(|p| !p.is_empty()),
            form: ctx.form,
            can_upload: ctx
                .signed_in
                .access
                .allows(SCREEN, Permission::Modify, ctx.scope),
            can_archive: ctx
                .signed_in
                .access
                .allows(SCREEN, Permission::Delete, ctx.scope),
            notice: ctx.notice,
            csrf_token: ctx.csrf_token.to_string(),
        })
    }
}

// ===== Storage locations =====

pub struct StorageLocations;

static LOCATION_COLUMNS: [Column; 2] = [
    Column {
        key: "name",
        label: "Storage location",
        sql: "x.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "pieces",
        label: "Pieces kept here",
        sql: "(SELECT count(*) FROM equipment_items i
                WHERE i.storage_location_id = x.pkid AND i.archived_at IS NULL)",
        kind: Kind::Int,
        shown: true,
    },
];

static LOCATION_DEF: ListDef = ListDef {
    code: "storage_locations",
    title: "Storage locations",
    from: "storage_locations x",
    id: "x.pkid",
    live: Some("x.archived_at IS NULL"),
    columns: &LOCATION_COLUMNS,
    sort: &[("name", false)],
};

static LOCATION_FIELDS: [Field; 2] = [
    Field {
        name: "name",
        label: "Name",
        kind: FieldKind::Text(200),
        required: true,
        help: "A room, shelf, cage or bin, such as Gear room, shelf B3.",
    },
    Field {
        name: "notes",
        label: "Notes",
        kind: FieldKind::Markdown,
        required: false,
        help: "Markdown: how to find it.",
    },
];

impl ListResource for StorageLocations {
    const PATH: &'static str = "/storage-locations";
    const DEF: &'static ListDef = &LOCATION_DEF;

    fn can_view(access: &Access) -> bool {
        can_view(access)
    }

    fn can_insert(access: &Access) -> bool {
        can_insert(access)
    }
}

impl Resource for StorageLocations {
    const NOUN: &'static str = "storage location";
    const FIELDS: &'static [Field] = &LOCATION_FIELDS;

    fn need(permission: Permission, scope: Scope) -> Need {
        need(permission, scope)
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            "SELECT name, notes FROM storage_locations WHERE pkid = $1 AND archived_at IS NULL",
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
            "INSERT INTO storage_locations (name, notes) VALUES ($1, $2) RETURNING pkid",
            input.text("name"),
            input.text("notes"),
        )
        .fetch_one(conn)
        .await
    }

    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE storage_locations SET name = $2, notes = $3
              WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.text("name"),
            input.text("notes"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    // Pieces kept here keep the link as history; their pages show no location until moved.
    archive_row!("storage_locations");

    fn explain(constraint: &str) -> Option<&'static str> {
        explain(constraint)
    }

    markdown_fields!("storage_locations", "notes");
}

// ===== Items =====

pub struct Items;

static ITEM_COLUMNS: [Column; 9] = [
    Column {
        key: "asset_tag",
        label: "Tag",
        sql: "x.asset_tag",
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
        key: "kind",
        label: "Kind",
        sql: "k.label",
        kind: Kind::Text,
        shown: false,
    },
    Column {
        key: "nickname",
        label: "Nickname",
        sql: "x.nickname",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "serial_number",
        label: "Serial",
        sql: "x.serial_number",
        kind: Kind::Text,
        shown: false,
    },
    Column {
        key: "stage",
        label: "State",
        sql: "coalesce(su.label, ws.label)",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "inside",
        label: "Inside",
        sql: "w.holders",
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
    Column {
        key: "rented",
        label: "Rented",
        sql: "EXISTS (SELECT 1 FROM rental_items r WHERE r.item_id = x.pkid AND r.archived_at IS NULL)",
        kind: Kind::Bool,
        shown: false,
    },
];

static ITEM_DEF: ListDef = ListDef {
    code: "equipment_items",
    title: "Equipment",
    from: "equipment_items x
           JOIN equipment_models m ON m.pkid = x.model_id
           JOIN equipment_kinds k ON k.pkid = m.kind_id
           JOIN workflow_state_usage su ON su.workflow_id = x.workflow_id AND su.state_id = x.state_id
           JOIN workflow_states ws ON ws.pkid = x.state_id
           LEFT JOIN equipment_whereabouts w ON w.item_id = x.pkid",
    id: "x.pkid",
    live: Some("x.archived_at IS NULL"),
    columns: &ITEM_COLUMNS,
    sort: &[("asset_tag", false)],
};

static ITEM_FIELDS: [Field; 6] = [
    Field {
        name: "model_id",
        label: "Model",
        kind: FieldKind::Choice,
        required: true,
        help: "The asset tag number comes from the database when you save. Print it on a label.",
    },
    Field {
        name: "nickname",
        label: "Nickname (optional)",
        kind: FieldKind::Text(200),
        required: false,
        help: "Such as Camera B.",
    },
    Field {
        name: "serial_number",
        label: "Maker's serial number (optional)",
        kind: FieldKind::Text(200),
        required: false,
        help: "",
    },
    Field {
        name: "storage_location_id",
        label: "Kept at (optional)",
        kind: FieldKind::Choice,
        required: false,
        help: "Its home between jobs. Empty: it is kept wherever what holds it is kept.",
    },
    Field {
        name: "acquired_at",
        label: "Acquired (optional)",
        kind: FieldKind::Time,
        required: false,
        help: "",
    },
    Field {
        name: "workflow_id",
        label: "Workflow (optional)",
        kind: FieldKind::Choice,
        required: false,
        help: "Empty: the default, or the one it is on now.",
    },
];

impl ListResource for Items {
    const PATH: &'static str = "/equipment";
    const DEF: &'static ListDef = &ITEM_DEF;

    fn can_view(access: &Access) -> bool {
        can_view(access)
    }

    fn can_insert(access: &Access) -> bool {
        can_insert(access)
    }
}

/// Live storage locations, by name.
async fn location_choices(conn: &mut PgConnection) -> Result<Vec<Choice>, sqlx::Error> {
    Ok(sqlx::query!(
        "SELECT pkid, name FROM storage_locations WHERE archived_at IS NULL ORDER BY lower(name)"
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|l| choice(l.pkid, l.name))
    .collect())
}

/// One line about a piece on its page.
pub struct Piece {
    pub pkid: Uuid,
    pub label: String,
}

/// A report on a piece's page.
struct IssueRow {
    pkid: Uuid,
    reported: String,
    description: String,
}

/// Where a piece has been packed.
struct Packed {
    package_id: Uuid,
    package: String,
    when: String,
    status: String,
}

#[derive(Template)]
#[template(path = "gear/item.html")]
struct ItemPage {
    title: String,
    path: &'static str,
    id: Uuid,
    form: FormView,
    has_diagram: bool,
    notice: Option<&'static str>,
    csrf_token: String,
    asset_tag: i64,
    model: String,
    /// The model, when it has a thumbnail to show.
    thumbnail: Option<Uuid>,
    kind: String,
    holders: String,
    location: String,
    rental: Option<(Uuid, String)>,
    holder: Option<Piece>,
    holds: Vec<Piece>,
    issues: Vec<IssueRow>,
    packed: Vec<Packed>,
    stage: StageView,
    can_step: bool,
    can_archive: bool,
}

impl Resource for Items {
    const NOUN: &'static str = "piece of equipment";
    const FIELDS: &'static [Field] = &ITEM_FIELDS;
    const ARCHIVE: Option<&'static str> = Some("Retire (sold, written off or gone)");

    fn need(permission: Permission, scope: Scope) -> Need {
        need(permission, scope)
    }

    async fn choices(
        conn: &mut PgConnection,
        _access: &Access,
    ) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
        Ok(HashMap::from([
            ("model_id", model_choices(&mut *conn, Some(true)).await?),
            ("storage_location_id", location_choices(&mut *conn).await?),
            ("workflow_id", workflow_choices(conn, KIND).await?),
        ]))
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT m.name || ' #' || i.asset_tag || coalesce(' (' || i.nickname || ')', '')
                        AS "title!",
                      i.model_id::text AS "model_id!", coalesce(i.nickname, '') AS "nickname!",
                      coalesce(i.serial_number, '') AS "serial_number!",
                      coalesce(i.storage_location_id::text, '') AS "storage_location_id!",
                      coalesce(to_char(i.acquired_at AT TIME ZONE $2, $3), '') AS "acquired_at!",
                      i.workflow_id::text AS "workflow_id!"
                 FROM equipment_items i JOIN equipment_models m ON m.pkid = i.model_id
                WHERE i.pkid = $1 AND i.archived_at IS NULL"#,
            id,
            zone,
            INPUT_TIME
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.title,
            values: HashMap::from([
                ("model_id".into(), r.model_id),
                ("nickname".into(), r.nickname),
                ("serial_number".into(), r.serial_number),
                ("storage_location_id".into(), r.storage_location_id),
                ("acquired_at".into(), r.acquired_at),
                ("workflow_id".into(), r.workflow_id),
            ]),
        }))
    }

    /// A new piece starts Ready (the first stage of its workflow) and gets the next asset tag.
    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        let at = workflow::start(&mut *conn, &KIND, input.id("workflow_id"), None)
            .await
            .map_err(database_error)?;
        add_item(conn, at, input).await
    }

    /// Changing the model carries its rank (refused if it no longer fits what holds it or
    /// what it holds); another workflow keeps the stage, and is refused if it lacks it.
    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE equipment_items i
                SET model_id = m.pkid, nest_rank = m.nest_rank, is_tagged = m.is_tagged,
                    nickname = $3, serial_number = $4, storage_location_id = $5,
                    acquired_at = $6, workflow_id = coalesce($7, i.workflow_id)
               FROM equipment_models m
              WHERE i.pkid = $1 AND i.archived_at IS NULL AND m.pkid = $2",
            id,
            input.id("model_id"),
            input.opt_text("nickname"),
            input.opt_text("serial_number"),
            input.id("storage_location_id"),
            input.time("acquired_at"),
            input.id("workflow_id"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    /// Retiring takes it out of whatever holds it, and takes out what it holds.
    async fn archive(conn: &mut PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
        sqlx::query!(
            "UPDATE equipment_contents SET removed_at = now()
              WHERE (item_id = $1 OR container_id = $1) AND removed_at IS NULL",
            id
        )
        .execute(&mut *conn)
        .await?;
        let done = sqlx::query!(
            "UPDATE equipment_items SET archived_at = now() WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .execute(conn)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    fn explain(constraint: &str) -> Option<&'static str> {
        explain(constraint)
    }

    async fn page(ctx: PageContext<'_>) -> Result<Response, AppError> {
        let mut conn = ctx.pool.acquire().await?;
        let zone = ctx.signed_in.user.time_zone.as_str();
        let i = sqlx::query!(
            r#"SELECT i.asset_tag, m.name AS model, k.label AS kind, i.workflow_id, i.state_id,
                      m.pkid AS model_id, m.thumbnail_path IS NOT NULL AS "has_thumbnail!",
                      coalesce(w.holders, '') AS "holders!", coalesce(w.location, '') AS "location!"
                 FROM equipment_items i
                 JOIN equipment_models m ON m.pkid = i.model_id
                 JOIN equipment_kinds k ON k.pkid = m.kind_id
                 LEFT JOIN equipment_whereabouts w ON w.item_id = i.pkid
                WHERE i.pkid = $1"#,
            ctx.id
        )
        .fetch_one(&mut *conn)
        .await?;
        let access = &ctx.signed_in.access;
        // The rental it came in on, named only to someone who may see that calendar's needs.
        let rental = sqlx::query!(
            "SELECT n.pkid, n.name, n.calendar_id FROM rental_items r
               JOIN shoot_needs n ON n.pkid = r.need_id
              WHERE r.item_id = $1 AND r.archived_at IS NULL",
            ctx.id
        )
        .fetch_optional(&mut *conn)
        .await?
        .map(|r| {
            if access.allows(
                Screen::ShootNeeds,
                Permission::View,
                Scope::Calendar(r.calendar_id),
            ) {
                (r.pkid, r.name)
            } else {
                (Uuid::nil(), "a rental".to_string())
            }
        });
        let holder = sqlx::query!(
            r#"SELECT c.container_id, m.name || ' #' || h.asset_tag
                        || coalesce(' (' || h.nickname || ')', '') AS "label!"
                 FROM equipment_contents c
                 JOIN equipment_items h ON h.pkid = c.container_id
                 JOIN equipment_models m ON m.pkid = h.model_id
                WHERE c.item_id = $1 AND c.removed_at IS NULL"#,
            ctx.id
        )
        .fetch_optional(&mut *conn)
        .await?
        .map(|h| Piece {
            pkid: h.container_id,
            label: h.label,
        });
        let holds = sqlx::query!(
            r#"SELECT c.item_id, m.name || ' #' || x.asset_tag
                        || coalesce(' (' || x.nickname || ')', '') AS "label!"
                 FROM equipment_contents c
                 JOIN equipment_items x ON x.pkid = c.item_id
                 JOIN equipment_models m ON m.pkid = x.model_id
                WHERE c.container_id = $1 AND c.removed_at IS NULL
                ORDER BY x.nest_rank, x.asset_tag"#,
            ctx.id
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|h| Piece {
            pkid: h.item_id,
            label: h.label,
        })
        .collect();
        let issues = sqlx::query!(
            r#"SELECT pkid, to_char(reported_at AT TIME ZONE $2, $3) AS "reported!", description
                 FROM equipment_issues
                WHERE item_id = $1 AND resolved_at IS NULL AND archived_at IS NULL
                ORDER BY reported_at"#,
            ctx.id,
            zone,
            SHOW_TIME
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|r| IssueRow {
            pkid: r.pkid,
            reported: r.reported,
            description: r.description,
        })
        .collect();
        // Its packing history, on the calendars where the person may see packing.
        let calendars = access.calendars(Screen::Packages, Permission::View);
        let packed = sqlx::query!(
            r#"SELECT p.pkid, p.calendar_id, a.name || ': ' || p.name AS "package!",
                      to_char(lower(pi.period) AT TIME ZONE $2, $3) AS "when!",
                      pi.packed_at IS NOT NULL AS "packed!",
                      pi.checked_out_at IS NOT NULL AS "out!",
                      pi.checked_in_at IS NOT NULL AS "back!"
                 FROM package_items pi
                 JOIN packages p ON p.pkid = pi.package_id AND p.archived_at IS NULL
                 JOIN appointments a ON a.pkid = p.appointment_id AND a.archived_at IS NULL
                WHERE pi.item_id = $1 AND pi.archived_at IS NULL
                ORDER BY lower(pi.period) DESC
                LIMIT 50"#,
            ctx.id,
            zone,
            SHOW_TIME
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .filter(|p| calendars.contains(p.calendar_id))
        .map(|p| Packed {
            package_id: p.pkid,
            package: p.package,
            when: p.when,
            status: if p.back {
                "Back in"
            } else if p.out {
                "Out"
            } else if p.packed {
                "Packed"
            } else {
                "Booked"
            }
            .to_string(),
        })
        .collect();
        let stage = steps::stage_view(
            &mut conn,
            &workflow::At {
                workflow_id: i.workflow_id,
                state_id: i.state_id,
            },
        )
        .await?;
        render(ItemPage {
            title: ctx.record.title,
            path: Self::PATH,
            id: ctx.id,
            has_diagram: ctx.form.has_diagram(),
            form: ctx.form,
            notice: ctx.notice,
            csrf_token: ctx.csrf_token.to_string(),
            asset_tag: i.asset_tag,
            model: i.model,
            thumbnail: i.has_thumbnail.then_some(i.model_id),
            kind: i.kind,
            holders: i.holders,
            location: i.location,
            rental,
            holder,
            holds,
            issues,
            packed,
            stage,
            can_step: access.allows(SCREEN, Permission::Modify, ctx.scope),
            can_archive: access.allows(SCREEN, Permission::Delete, ctx.scope),
        })
    }
}

/// Adds a piece of a tagged model at `at` (the start of its workflow), from a form with
/// model_id, nickname, serial_number and optionally storage_location_id and acquired_at.
pub async fn add_item(
    conn: &mut PgConnection,
    at: workflow::At,
    input: &Input,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar!(
        "INSERT INTO equipment_items (workflow_id, state_id, model_id, nest_rank, is_tagged,
                                      nickname, serial_number, storage_location_id, acquired_at)
         SELECT $1, $2, m.pkid, m.nest_rank, m.is_tagged, $4, $5, $6, $7
           FROM equipment_models m WHERE m.pkid = $3
         RETURNING pkid",
        at.workflow_id,
        at.state_id,
        input.id("model_id"),
        input.opt_text("nickname"),
        input.opt_text("serial_number"),
        input.id("storage_location_id"),
        input.time("acquired_at"),
    )
    .fetch_one(conn)
    .await
}

impl Stepped for Items {
    async fn lock(conn: &mut PgConnection, id: Uuid) -> Result<Option<workflow::At>, sqlx::Error> {
        sqlx::query_as!(
            workflow::At,
            "SELECT workflow_id, state_id FROM equipment_items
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
            "UPDATE equipment_items SET state_id = $2 WHERE pkid = $1",
            id,
            to_state_id
        )
        .execute(conn)
        .await?;
        Ok(())
    }
}

#[derive(Debug, Deserialize)]
pub struct PutInForm {
    pub csrf_token: String,
    pub container_tag: String,
}

/// Puts a piece inside (or onto) the one with the typed asset tag, taking it out of whatever
/// held it. The database refuses a holder that doesn't rank lower.
async fn put_in(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    Form(form): Form<PutInForm>,
) -> Result<Response, AppError> {
    let scope = crud::stored_scope::<Items>(&state.pool, id).await?;
    let mut tx = write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        &form.csrf_token,
        need(Permission::Modify, scope),
    )
    .await?;
    let outcome = async {
        let Some(container) = item_by_tag(&mut tx, &form.container_tag).await? else {
            return Ok(Err(format!(
                "No piece in use has the asset tag {}.",
                form.container_tag.trim()
            )));
        };
        sqlx::query!(
            "UPDATE equipment_contents SET removed_at = now()
              WHERE item_id = $1 AND removed_at IS NULL",
            id
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!(
            "INSERT INTO equipment_contents (item_id, item_rank, container_id, container_rank)
             SELECT i.pkid, i.nest_rank, c.pkid, c.nest_rank
               FROM equipment_items i, equipment_items c WHERE i.pkid = $1 AND c.pkid = $2",
            id,
            container
        )
        .execute(&mut *tx)
        .await?;
        Ok(Ok(()))
    }
    .await;
    finish::<Items>(&state.pool, &signed_in, &form.csrf_token, id, tx, outcome).await
}

/// Takes a piece out of whatever holds it.
async fn take_out(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    Form(form): Form<crud::CsrfOnly>,
) -> Result<Response, AppError> {
    let scope = crud::stored_scope::<Items>(&state.pool, id).await?;
    let mut tx = write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        &form.csrf_token,
        need(Permission::Modify, scope),
    )
    .await?;
    let outcome = sqlx::query!(
        "UPDATE equipment_contents SET removed_at = now() WHERE item_id = $1 AND removed_at IS NULL",
        id
    )
    .execute(&mut *tx)
    .await
    .map(|_| Ok(()));
    finish::<Items>(&state.pool, &signed_in, &form.csrf_token, id, tx, outcome).await
}

// ===== Wear and damage =====

pub struct Issues;

static ISSUE_COLUMNS: [Column; 5] = [
    Column {
        key: "reported_at",
        label: "Reported",
        sql: "x.reported_at",
        kind: Kind::Time,
        shown: true,
    },
    Column {
        key: "piece",
        label: "Piece",
        sql: "m.name || ' #' || i.asset_tag",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "description",
        label: "What's wrong",
        sql: "x.description",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "open",
        label: "Open",
        sql: "x.resolved_at IS NULL",
        kind: Kind::Bool,
        shown: true,
    },
    Column {
        key: "resolved_at",
        label: "Resolved",
        sql: "x.resolved_at",
        kind: Kind::Time,
        shown: false,
    },
];

static ISSUE_DEF: ListDef = ListDef {
    code: "equipment_issues",
    title: "Wear and damage",
    from: "equipment_issues x
           JOIN equipment_items i ON i.pkid = x.item_id
           JOIN equipment_models m ON m.pkid = i.model_id",
    id: "x.pkid",
    live: Some("x.archived_at IS NULL"),
    columns: &ISSUE_COLUMNS,
    sort: &[("reported_at", true)],
};

static ISSUE_FIELDS: [Field; 3] = [
    Field {
        name: "item_id",
        label: "Piece",
        kind: FieldKind::Choice,
        required: true,
        help: "",
    },
    Field {
        name: "description",
        label: "What's wrong",
        kind: FieldKind::Text(500),
        required: true,
        help: "Such as cracked hot shoe, or battery holds 40%. To take it out of service, \
               also step it to Damaged on its page.",
    },
    Field {
        name: "resolved_at",
        label: "Resolved (optional)",
        kind: FieldKind::Time,
        required: false,
        help: "When it was fixed, or found to be fine.",
    },
];

impl ListResource for Issues {
    const PATH: &'static str = "/equipment-issues";
    const DEF: &'static ListDef = &ISSUE_DEF;

    fn can_view(access: &Access) -> bool {
        can_view(access)
    }

    fn can_insert(access: &Access) -> bool {
        can_insert(access)
    }
}

impl Resource for Issues {
    const NOUN: &'static str = "wear or damage report";
    const FIELDS: &'static [Field] = &ISSUE_FIELDS;
    const ARCHIVE: Option<&'static str> = Some("Archive (reported by mistake)");

    fn need(permission: Permission, scope: Scope) -> Need {
        need(permission, scope)
    }

    async fn scope(conn: &mut PgConnection, id: Uuid) -> Result<Option<Scope>, sqlx::Error> {
        let found = sqlx::query_scalar!(
            "SELECT pkid FROM equipment_issues WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(found.map(|_| Scope::Company))
    }

    async fn choices(
        conn: &mut PgConnection,
        _access: &Access,
    ) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
        Ok(HashMap::from([("item_id", piece_choices(conn).await?)]))
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT m.name || ' #' || i.asset_tag || ': ' || x.description AS "title!",
                      x.item_id::text AS "item_id!", x.description,
                      coalesce(to_char(x.resolved_at AT TIME ZONE $2, $3), '') AS "resolved_at!"
                 FROM equipment_issues x
                 JOIN equipment_items i ON i.pkid = x.item_id
                 JOIN equipment_models m ON m.pkid = i.model_id
                WHERE x.pkid = $1 AND x.archived_at IS NULL"#,
            id,
            zone,
            INPUT_TIME
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.title,
            values: HashMap::from([
                ("item_id".into(), r.item_id),
                ("description".into(), r.description),
                ("resolved_at".into(), r.resolved_at),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar!(
            "INSERT INTO equipment_issues (item_id, description, resolved_at)
             VALUES ($1, $2, $3) RETURNING pkid",
            input.id("item_id"),
            input.text("description"),
            input.time("resolved_at"),
        )
        .fetch_one(conn)
        .await
    }

    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE equipment_issues SET item_id = $2, description = $3, resolved_at = $4
              WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.id("item_id"),
            input.text("description"),
            input.time("resolved_at"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    archive_row!("equipment_issues");

    fn explain(constraint: &str) -> Option<&'static str> {
        explain(constraint)
    }
}

/// Every live piece, by model and asset tag.
pub async fn piece_choices(conn: &mut PgConnection) -> Result<Vec<Choice>, sqlx::Error> {
    Ok(sqlx::query!(
        r#"SELECT i.pkid, m.name || ' #' || i.asset_tag
                    || coalesce(' (' || i.nickname || ')', '') AS "label!"
             FROM equipment_items i JOIN equipment_models m ON m.pkid = i.model_id
            WHERE i.archived_at IS NULL
            ORDER BY lower(m.name), i.asset_tag"#
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|i| choice(i.pkid, i.label))
    .collect())
}

/// The words for the rules gear can break, on every gear screen.
pub fn explain(constraint: &str) -> Option<&'static str> {
    Some(match constraint {
        "equipment_models_name_unique" => "There is already a model with that name.",
        "equipment_models_thumbnail_ok" => {
            "Give a picture inside the file root, such as Gear/fx3.jpg: no leading /, no . or \
             .. parts, ending in .png, .jpg, .jpeg, .gif, .webp or .avif."
        }
        "storage_locations_name_unique" => "There is already a storage location with that name.",
        "equipment_items_tagged" | "equipment_items_model_tagged" => {
            "Consumables are counted, not tagged: pick a model of another kind, or keep tagged \
             pieces off a consumable."
        }
        "equipment_items_serial_unique" => {
            "A piece of that model with that serial number is already in use."
        }
        "equipment_items_serial_ok" => "Leave the serial number empty or fill it in.",
        "equipment_items_nickname_ok" => "Leave the nickname empty or fill it in.",
        "equipment_contents_holder_ranks_lower" => {
            "That can't hold it: crates hold cases, cases hold gear, and gear holds accessories, \
             never the other way round."
        }
        "equipment_contents_one_place" => "A piece can only be in one place at a time.",
        "equipment_issues_resolved_after_report" => {
            "It can only be resolved after it was reported."
        }
        "package_supplies_model_counted" | "package_supplies_consumables_only" => {
            "Only consumables are counted as supplies; tagged gear is added piece by piece."
        }
        "package_templates_name_unique" => "There is already a kit list with that name.",
        "package_template_items_once" => "That model is already on the kit list.",
        "package_template_items_quantity_ok"
        | "package_needs_quantity_ok"
        | "package_supplies_quantity_ok" => "How many must be 1 or more.",
        "kits_name_unique" => "There is already a kit with that name.",
        "kits_one_per_crate" => "That crate already holds another kit.",
        "packages_name_unique" => "That appointment already has a package with that name.",
        "packages_on_appointment" => {
            "A package can only move to an appointment on its own calendar."
        }
        "package_needs_once" => "The package already needs that model; change its count instead.",
        "package_supplies_once" => {
            "That supply is already in the package; change its count instead."
        }
        "package_items_once" => "That piece is already in this package.",
        "package_items_no_double_booking" => {
            "That piece (or something in it) is already packed for another appointment at an \
             overlapping time."
        }
        "package_items_packed_before_out" => "Tick it packed before it is checked out.",
        "package_items_out_before_in" | "package_items_in_needs_out" => {
            "It can only be checked in after it was checked out."
        }
        "rental_items_on_rental" => {
            "Only a rental need can hold rented pieces: one that has some stays a rental."
        }
        "rental_items_one_hire" => "That piece is already on another rental.",
        _ => return None,
    })
}
