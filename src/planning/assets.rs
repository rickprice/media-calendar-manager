//! Assets: the calendar's library of media a video needs before it can publish (footage,
//! graphics, music, thumbnails, captions). One asset can be used by many videos and segments,
//! so it belongs to the calendar, not to a video. Its page shows its stage and the Where used
//! report: every video (and segment) that uses it, and when each needs it.

use std::collections::HashMap;

use askama::Template;
use axum::{
    extract::{DefaultBodyLimit, Multipart, Path, Request, State},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
    Router,
};
use sqlx::{PgConnection, Postgres, QueryBuilder};
use tower_sessions::Session;
use uuid::Uuid;

use super::{
    can_add, can_open, choice, database_error,
    steps::{self, StageView, Stepped},
    viewable, workflow_choices,
};
use crate::{
    access::{Access, Permission, Scope, Screen},
    admin::{INPUT_TIME, SHOW_TIME},
    audit::{self, RequestMeta},
    auth::SignedIn,
    crud::{
        form::{Adder, Choice, Field, FieldKind, FormView, Input},
        list::{Column, Kind, ListDef},
        write::Need,
        ListResource, PageContext, Record, Resource,
    },
    csrf,
    error::{render, AppError},
    files, folders, uploads, AppState,
};

pub struct Assets;

pub const KIND: workflow::Kind = workflow::Kind("asset");
const SCREEN: Screen = Screen::Assets;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            &format!("{}/{{id}}/step", Assets::PATH),
            post(steps::step::<Assets>),
        )
        .route(&format!("{}/{{id}}/file", Assets::PATH), get(open_file))
        .route(
            &format!("{}/{{id}}/upload", Assets::PATH),
            post(upload_file).layer(DefaultBodyLimit::disable()),
        )
}

/// Saves a file sent from the browser (a phone's photo or video, usually) on the NAS and makes
/// it the asset's file. It goes in the folder of the asset's file now, else the folder
/// suggested for it; the old file stays where it is. Needs Modify on the asset's calendar.
async fn upload_file(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    form: Multipart,
) -> Result<Response, AppError> {
    let scope = crate::crud::stored_scope::<Assets>(&state.pool, id).await?;
    if !signed_in.access.allows(SCREEN, Permission::Modify, scope) {
        return Err(AppError::Forbidden);
    }
    let refuse = |message: String| async {
        let token = csrf::token(&session).await?;
        crate::crud::record_page::<Assets>(&state.pool, &signed_in, &token, id, None, Some(message))
            .await
    };
    let mut conn = state.pool.acquire().await?;
    let Some(root) = files::root(&mut conn).await? else {
        return refuse("No file root is set, so there is nowhere to put the file. An admin sets it under Settings.".into()).await;
    };
    let row = sqlx::query!(
        "SELECT file_path, asset_folder(pkid) AS folder FROM assets WHERE pkid = $1",
        id
    )
    .fetch_one(&mut *conn)
    .await?;
    drop(conn);
    let folder = match (row.file_path.as_deref(), row.folder) {
        (Some(path), _) => uploads::folder_of(path).to_string(),
        (None, Some(folder)) => folder,
        (None, None) => {
            return refuse(
                "Its calendar has no folder on the NAS yet. Give the calendar a folder first."
                    .into(),
            )
            .await
        }
    };
    let received = match uploads::receive(form, &session, &root.path, |_| None).await? {
        Ok(received) => received,
        Err(message) => return refuse(message).await,
    };
    let name = received.name.clone();
    // A video's folder is made whole the first time a file goes in it.
    crate::folders::prepare(&mut *state.pool.acquire().await?, &root.path, &folder).await?;
    let path = match received.place(&root.path, &folder, &name).await? {
        Ok(path) => path,
        Err(message) => return refuse(message).await,
    };
    let saved = async {
        let mut tx = audit::begin(&state.pool, Some(signed_in.user.pkid), &meta).await?;
        let done = sqlx::query!(
            "UPDATE assets SET file_path = $2 WHERE pkid = $1 AND archived_at IS NULL",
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
            Ok(Redirect::to(&format!("{}/{id}?notice=uploaded", Assets::PATH)).into_response())
        }
        Ok(false) => {
            uploads::discard_new(&root.path, &path).await;
            Err(AppError::NotFound)
        }
        Err(err) => {
            uploads::discard_new(&root.path, &path).await;
            match crate::crud::write::refusal_message(&err, Assets::explain) {
                Some(message) => refuse(message).await,
                None => Err(err.into()),
            }
        }
    }
}

/// Sends the asset's file from the file root, to anyone who can see the asset.
async fn open_file(
    State(state): State<AppState>,
    signed_in: SignedIn,
    Path(id): Path<Uuid>,
    request: Request,
) -> Result<Response, AppError> {
    let mut conn = state.pool.acquire().await?;
    let scope = asset_scope(&mut conn, Some(id))
        .await?
        .ok_or(AppError::NotFound)?;
    if !signed_in.access.allows(SCREEN, Permission::View, scope) {
        return Err(AppError::Forbidden);
    }
    let path = sqlx::query_scalar!("SELECT file_path FROM assets WHERE pkid = $1", id)
        .fetch_one(&mut *conn)
        .await?
        .ok_or(AppError::NotFound)?;
    files::send(&mut conn, &path, request).await
}

static COLUMNS: [Column; 10] = [
    Column {
        key: "calendar",
        label: "Calendar",
        sql: "c.name",
        kind: Kind::Text,
        shown: false,
    },
    Column {
        key: "name",
        label: "Asset",
        sql: "a.name",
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
        key: "stage",
        label: "Stage",
        sql: "coalesce(u.label, ws.label)",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "needed_at",
        label: "First needed",
        sql: "(SELECT min(au.needed_at) FROM asset_uses au WHERE au.asset_id = a.pkid)",
        kind: Kind::Time,
        shown: true,
    },
    Column {
        key: "uses",
        label: "Used by",
        sql: "(SELECT count(DISTINCT au.video_id) FROM asset_uses au WHERE au.asset_id = a.pkid)::int",
        kind: Kind::Int,
        shown: true,
    },
    Column {
        key: "file_path",
        label: "File",
        sql: "a.file_path",
        kind: Kind::Text,
        shown: false,
    },
    Column {
        key: "location",
        label: "Location",
        sql: "a.location",
        kind: Kind::Text,
        shown: false,
    },
    Column {
        key: "license_source",
        label: "Licensed from",
        sql: "a.license_source",
        kind: Kind::Text,
        shown: false,
    },
    Column {
        key: "license_expires_at",
        label: "Licence expires",
        sql: "a.license_expires_at",
        kind: Kind::Time,
        shown: false,
    },
];

static DEF: ListDef = ListDef {
    code: "assets",
    title: "Assets",
    from: "assets a
           JOIN calendars c ON c.pkid = a.calendar_id
           JOIN asset_kinds k ON k.pkid = a.kind_id
           JOIN workflow_state_usage u ON u.workflow_id = a.workflow_id AND u.state_id = a.state_id
           JOIN workflow_states ws ON ws.pkid = a.state_id",
    id: "a.pkid",
    live: Some("a.archived_at IS NULL AND c.archived_at IS NULL"),
    columns: &COLUMNS,
    sort: &[("needed_at", false), ("name", false)],
};

static FIELDS: [Field; 14] = [
    Field {
        name: "calendar_id",
        label: "Calendar",
        kind: FieldKind::Choice,
        required: true,
        help: "Whose asset library it is in. Fixed once added.",
    },
    Field {
        name: "kind_id",
        label: "Kind",
        kind: FieldKind::Choice,
        required: true,
        help: "",
    },
    Field {
        name: "name",
        label: "Name",
        kind: FieldKind::Text(200),
        required: true,
        help: "Such as Intro music, or Episode 12 thumbnail.",
    },
    Field {
        name: "file_path",
        label: "File (optional)",
        kind: FieldKind::Text(1000),
        required: false,
        help: "Where it is in the company file root, such as main-brand/library/music/intro.wav. \
               A full path inside the root is shortened for you. A bare file name such as \
               intro.wav goes in the suggested folder: the episode's when one video uses it, \
               else the calendar's library for its kind.",
    },
    Field {
        name: "appointment_id",
        label: "Shoot it came from (optional)",
        kind: FieldKind::Choice,
        required: false,
        help: "For footage and photos: everyone booked on that shoot, and its location, need a \
               signed release before a video using it can go out.",
    },
    Field {
        name: "camera_id",
        label: "Camera or recorder (optional)",
        kind: FieldKind::Choice,
        required: false,
        help: "For footage, photos and sound: the piece of your gear that made it. Filled in \
               from the file's serial number when it is found on the NAS.",
    },
    Field {
        name: "location_id",
        label: "Where it was filmed (optional)",
        kind: FieldKind::Choice,
        required: false,
        help: "For footage not from one of your shoots: the place needs a signed location \
               release, unless it is marked No release needed. People in it are added under People in footage.",
    },
    Field {
        name: "needs_no_release",
        label: "Nothing in it needs a release",
        kind: FieldKind::Bool,
        required: false,
        help: "No one recognisable and no private place (a licensed stock clip, a sunset). \
               Leave the shoot and place empty then.",
    },
    Field {
        name: "location",
        label: "Other location (optional)",
        kind: FieldKind::Text(1000),
        required: false,
        help: "A web link, or where else to find it.",
    },
    Field {
        name: "notes",
        label: "Notes",
        kind: FieldKind::Markdown,
        required: false,
        help: "Markdown.",
    },
    Field {
        name: "license_source",
        label: "Licensed from (optional)",
        kind: FieldKind::Text(200),
        required: false,
        help: "For anything you did not make: the library, artist or rights holder.",
    },
    Field {
        name: "license_terms",
        label: "Licence terms (optional)",
        kind: FieldKind::Text(1000),
        required: false,
        help: "Needs a source.",
    },
    Field {
        name: "license_expires_at",
        label: "Licence expires (optional)",
        kind: FieldKind::Time,
        required: false,
        help: "Needs a source.",
    },
    Field {
        name: "workflow_id",
        label: "Workflow (optional)",
        kind: FieldKind::Choice,
        required: false,
        help: "Empty: the default for a new asset, or the one it is on now.",
    },
];

impl ListResource for Assets {
    const PATH: &'static str = "/assets";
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

/// One use of the asset, for the Where used report.
struct UseRow {
    video_id: Uuid,
    video: String,
    segment: String,
    stage: String,
    notes: String,
    needed: String,
    archived: bool,
}

#[derive(Template)]
#[template(path = "planning/asset.html")]
struct AssetPage {
    title: String,
    path: &'static str,
    id: Uuid,
    form: FormView,
    has_diagram: bool,
    notice: Option<&'static str>,
    csrf_token: String,
    calendar: String,
    stage: StageView,
    can_step: bool,
    can_archive: bool,
    your_zone: String,
    /// The asset's file in the file root, opened through `/assets/{id}/file`.
    file_path: Option<String>,
    /// Its full path on the person's own computer (or the server's, if they haven't said),
    /// for them to copy. None when no root is known.
    copy_path: Option<String>,
    /// None when the person can't see the calendar's videos.
    uses: Option<Vec<UseRow>>,
    /// With no file yet: the folder its file would go in, with the path to copy.
    folder: Option<folders::View>,
    /// Whether the person may upload a file for it (Modify on its calendar).
    can_upload: bool,
    /// How its file can be previewed here: "image", "video", "audio" or "page"; None when a
    /// browser can't show it.
    preview: Option<&'static str>,
    /// Footage only: the people in it, each with their release status.
    people: Option<Vec<PersonRow>>,
}

/// A person named in a piece of footage.
struct PersonRow {
    talent_id: Uuid,
    name: String,
    status: String,
}

/// The calendar a live asset is on (its calendar live too).
pub async fn asset_scope(
    conn: &mut PgConnection,
    asset_id: Option<Uuid>,
) -> Result<Option<Scope>, sqlx::Error> {
    let Some(asset_id) = asset_id else {
        return Ok(None);
    };
    let calendar = sqlx::query_scalar!(
        "SELECT a.calendar_id FROM assets a
           JOIN calendars c ON c.pkid = a.calendar_id AND c.archived_at IS NULL
          WHERE a.pkid = $1 AND a.archived_at IS NULL",
        asset_id
    )
    .fetch_optional(conn)
    .await?;
    Ok(calendar.map(Scope::Calendar))
}

/// The live assets on calendars in `calendars`, labelled by calendar, name and kind.
pub async fn asset_choices(
    conn: &mut PgConnection,
    calendars: &crate::access::Calendars,
) -> Result<Vec<Choice>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT a.pkid, a.calendar_id, c.name || ': ' || a.name || ' (' || k.label || ')' AS "label!"
             FROM assets a
             JOIN calendars c ON c.pkid = a.calendar_id AND c.archived_at IS NULL
             JOIN asset_kinds k ON k.pkid = a.kind_id
            WHERE a.archived_at IS NULL
            ORDER BY lower(c.name), lower(a.name)"#
    )
    .fetch_all(conn)
    .await?;
    Ok(super::on(
        calendars,
        rows.into_iter()
            .map(|r| (r.pkid, r.calendar_id, r.label))
            .collect(),
    ))
}

impl Resource for Assets {
    const NOUN: &'static str = "asset";
    const FIELDS: &'static [Field] = &FIELDS;
    const ADDERS: &'static [Adder] = &[crate::shoots::company::ADD_LOCATION];

    fn need(permission: Permission, scope: Scope) -> Need {
        Need::Screen(SCREEN, permission, scope)
    }

    async fn scope(conn: &mut PgConnection, id: Uuid) -> Result<Option<Scope>, sqlx::Error> {
        asset_scope(conn, Some(id)).await
    }

    async fn insert_scope(
        conn: &mut PgConnection,
        input: &Input,
    ) -> Result<Option<Scope>, sqlx::Error> {
        let calendar = sqlx::query_scalar!(
            "SELECT pkid FROM calendars WHERE pkid = $1 AND archived_at IS NULL",
            input.id("calendar_id")
        )
        .fetch_optional(conn)
        .await?;
        Ok(calendar.map(Scope::Calendar))
    }

    async fn choices(
        conn: &mut PgConnection,
        access: &Access,
    ) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
        let calendars = viewable(access, SCREEN);
        let cals = sqlx::query!(
            "SELECT pkid, name FROM calendars WHERE archived_at IS NULL ORDER BY lower(name)"
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .filter(|c| calendars.contains(c.pkid))
        .map(|c| choice(c.pkid, c.name))
        .collect();
        let kinds =
            sqlx::query!("SELECT pkid, label FROM asset_kinds WHERE is_active ORDER BY sort_order")
                .fetch_all(&mut *conn)
                .await?
                .into_iter()
                .map(|k| choice(k.pkid, k.label))
                .collect();
        Ok(HashMap::from([
            (
                "appointment_id",
                crate::shoots::appointment_choices(conn, &calendars).await?,
            ),
            (
                "location_id",
                crate::shoots::company::location_choices(conn).await?,
            ),
            (
                "camera_id",
                crate::gear::equipment::piece_choices(conn).await?,
            ),
            ("calendar_id", cals),
            ("kind_id", kinds),
            ("workflow_id", workflow_choices(conn, KIND).await?),
        ]))
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT name, calendar_id::text AS "calendar_id!", kind_id::text AS "kind_id!",
                      coalesce(file_path, '') AS "file_path!",
                      coalesce(location, '') AS "location!", notes,
                      coalesce(license_source, '') AS "license_source!",
                      coalesce(license_terms, '') AS "license_terms!",
                      coalesce(to_char(license_expires_at AT TIME ZONE $2, $3), '') AS "license_expires_at!",
                      workflow_id::text AS "workflow_id!",
                      coalesce(appointment_id::text, '') AS "appointment_id!",
                      coalesce(location_id::text, '') AS "location_id!",
                      coalesce(camera_id::text, '') AS "camera_id!",
                      CASE WHEN needs_no_release THEN 'true' ELSE '' END AS "needs_no_release!"
                 FROM assets WHERE pkid = $1 AND archived_at IS NULL"#,
            id,
            zone,
            INPUT_TIME
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.name.clone(),
            values: HashMap::from([
                ("calendar_id".into(), r.calendar_id),
                ("kind_id".into(), r.kind_id),
                ("name".into(), r.name),
                ("file_path".into(), r.file_path),
                ("location".into(), r.location),
                ("notes".into(), r.notes),
                ("license_source".into(), r.license_source),
                ("license_terms".into(), r.license_terms),
                ("license_expires_at".into(), r.license_expires_at),
                ("workflow_id".into(), r.workflow_id),
                ("appointment_id".into(), r.appointment_id),
                ("location_id".into(), r.location_id),
                ("camera_id".into(), r.camera_id),
                ("needs_no_release".into(), r.needs_no_release),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        let file_path = file_path(&mut *conn, input).await?;
        let at = workflow::start(&mut *conn, &KIND, input.id("workflow_id"), None)
            .await
            .map_err(database_error)?;
        let id = sqlx::query_scalar!(
            "INSERT INTO assets (calendar_id, kind_id, name, workflow_id, state_id, location, notes,
                                 license_source, license_terms, license_expires_at, file_path,
                                 appointment_id, location_id, needs_no_release, camera_id)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15)
             RETURNING pkid",
            input.id("calendar_id"),
            input.id("kind_id"),
            input.text("name"),
            at.workflow_id,
            at.state_id,
            input.opt_text("location"),
            input.text("notes"),
            input.opt_text("license_source"),
            input.opt_text("license_terms"),
            input.time("license_expires_at"),
            file_path,
            input.id("appointment_id"),
            input.id("location_id"),
            input.bool("needs_no_release"),
            input.id("camera_id"),
        )
        .fetch_one(&mut *conn)
        .await?;
        folders::place_asset_file(conn, id).await?;
        Ok(id)
    }

    /// The calendar stays as it is: the access check was made there, and every use of the
    /// asset is on that calendar.
    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        let file_path = file_path(&mut *conn, input).await?;
        sqlx::query!(
            "UPDATE assets
                SET kind_id = $2, name = $3, location = $4, notes = $5, license_source = $6,
                    license_terms = $7, license_expires_at = $8,
                    workflow_id = coalesce($9, workflow_id), file_path = $10,
                    appointment_id = $11, location_id = $12, needs_no_release = $13,
                    camera_id = $14
              WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.id("kind_id"),
            input.text("name"),
            input.opt_text("location"),
            input.text("notes"),
            input.opt_text("license_source"),
            input.opt_text("license_terms"),
            input.time("license_expires_at"),
            input.id("workflow_id"),
            file_path,
            input.id("appointment_id"),
            input.id("location_id"),
            input.bool("needs_no_release"),
            input.id("camera_id"),
        )
        .execute(&mut *conn)
        .await?;
        folders::place_asset_file(conn, id).await
    }

    /// Archiving leaves its uses as they are; they drop out of every video's plan.
    async fn archive(conn: &mut PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
        let done = sqlx::query!(
            "UPDATE assets SET archived_at = now() WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .execute(conn)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    fn explain(constraint: &str) -> Option<&'static str> {
        Some(match constraint {
            "assets_license_has_source" => {
                "Licence terms and an expiry need the source the licence is from."
            }
            "assets_location_ok" | "assets_license_source_ok" => "Leave it empty or fill it in.",
            "assets_shoot_on_calendar" => "Pick a shoot on the asset's own calendar.",
            "assets_no_release_means_no_source" => {
                "Footage from a shoot or a place does need releases: untick \"Nothing in it needs \
                 a release\", or clear the shoot and the place."
            }
            "assets_file_path_ok" => {
                "Give a path inside the file root, such as Music/intro.wav: no leading /, \
                 and no . or .. parts."
            }
            _ => return None,
        })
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
            "SELECT notes FROM assets WHERE pkid = $1 AND archived_at IS NULL FOR UPDATE",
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
            sqlx::query!("UPDATE assets SET notes = $2 WHERE pkid = $1", id, text)
                .execute(conn)
                .await?;
        }
        Ok(())
    }

    async fn page(ctx: PageContext<'_>) -> Result<Response, AppError> {
        let mut conn = ctx.pool.acquire().await?;
        let zone = ctx.signed_in.user.time_zone.as_str();
        let a = sqlx::query!(
            "SELECT a.calendar_id, c.name AS calendar, a.workflow_id, a.state_id, a.file_path,
                    k.is_footage
               FROM assets a JOIN calendars c ON c.pkid = a.calendar_id
               JOIN asset_kinds k ON k.pkid = a.kind_id
              WHERE a.pkid = $1",
            ctx.id
        )
        .fetch_one(&mut *conn)
        .await?;
        let access = &ctx.signed_in.access;
        let scope = Scope::Calendar(a.calendar_id);
        // Where used: every use, archived ones last, by when each video needs it. The uses
        // are on the asset's own calendar, where the person needs to see videos too.
        let uses = if access.allows(Screen::Videos, Permission::View, scope) {
            Some(
                sqlx::query!(
                    r#"SELECT x.video_id AS "video_id!", x.video AS "video!",
                              x.segment AS "segment!", x.stage AS "stage!", x.notes AS "notes!",
                              to_char(x.needed_at AT TIME ZONE $2, $3) AS "needed!",
                              x.archived AS "archived!"
                         FROM (SELECT v.pkid AS video_id, v.working_title AS video, '' AS segment,
                                      coalesce(su.label, ws.label) AS stage, va.notes,
                                      local_to_utc(v.finish_local - va.needed_before, v.zone) AS needed_at,
                                      (va.archived_at IS NOT NULL OR v.archived_at IS NOT NULL) AS archived
                                 FROM video_assets va
                                 JOIN planned_videos v ON v.pkid = va.video_id
                                 JOIN workflow_state_usage su ON su.workflow_id = v.workflow_id AND su.state_id = v.state_id
                                 JOIN workflow_states ws ON ws.pkid = v.state_id
                                WHERE va.asset_id = $1
                               UNION ALL
                               SELECT v.pkid, v.working_title, s.title, coalesce(su.label, ws.label),
                                      sa.notes, local_to_utc(v.finish_local - sa.needed_before, v.zone),
                                      (sa.archived_at IS NOT NULL OR s.archived_at IS NOT NULL
                                       OR v.archived_at IS NOT NULL)
                                 FROM segment_assets sa
                                 JOIN segments s ON s.pkid = sa.segment_id
                                 JOIN planned_videos v ON v.pkid = s.video_id
                                 JOIN workflow_state_usage su ON su.workflow_id = v.workflow_id AND su.state_id = v.state_id
                                 JOIN workflow_states ws ON ws.pkid = v.state_id
                                WHERE sa.asset_id = $1) x
                        ORDER BY x.archived, x.needed_at, lower(x.video)"#,
                    ctx.id,
                    zone,
                    SHOW_TIME
                )
                .fetch_all(&mut *conn)
                .await?
                .into_iter()
                .map(|r| UseRow {
                    video_id: r.video_id,
                    video: r.video,
                    segment: r.segment,
                    stage: r.stage,
                    notes: r.notes,
                    needed: r.needed,
                    archived: r.archived,
                })
                .collect(),
            )
        } else {
            None
        };
        let people = if a.is_footage {
            Some(
                sqlx::query!(
                    r#"SELECT t.pkid, t.name, s.status AS "status!"
                         FROM asset_talent x
                         JOIN talent t ON t.pkid = x.talent_id
                         JOIN talent_release_status s ON s.talent_id = t.pkid
                        WHERE x.asset_id = $1 AND x.archived_at IS NULL
                        ORDER BY lower(t.name)"#,
                    ctx.id
                )
                .fetch_all(&mut *conn)
                .await?
                .into_iter()
                .map(|r| PersonRow {
                    talent_id: r.pkid,
                    name: r.name,
                    status: match r.status.as_str() {
                        "ok" => "signed",
                        "expired" => "expired",
                        _ => "nothing signed yet",
                    }
                    .to_string(),
                })
                .collect(),
            )
        } else {
            None
        };
        let folder = match &a.file_path {
            Some(_) => None,
            None => {
                let suggested = folders::asset_folder(&mut conn, ctx.id).await?;
                folders::view(&mut conn, suggested).await?
            }
        };
        let copy_path = match &a.file_path {
            Some(path) => files::root(&mut conn)
                .await?
                .map(|root| files::full_path(&root.path, path)),
            None => None,
        };
        let stage = steps::stage_view(
            &mut conn,
            &workflow::At {
                workflow_id: a.workflow_id,
                state_id: a.state_id,
            },
        )
        .await?;
        render(AssetPage {
            title: ctx.record.title,
            path: Self::PATH,
            id: ctx.id,
            has_diagram: ctx.form.has_diagram(),
            form: ctx.form,
            notice: ctx.notice,
            csrf_token: ctx.csrf_token.to_string(),
            calendar: a.calendar,
            stage,
            can_step: access.allows(SCREEN, Permission::Modify, scope),
            can_upload: access.allows(SCREEN, Permission::Modify, scope),
            can_archive: access.allows(SCREEN, Permission::Delete, scope),
            your_zone: zone.to_string(),
            copy_path,
            preview: a
                .file_path
                .as_deref()
                .and_then(files::Preview::of)
                .map(files::Preview::name),
            file_path: a.file_path,
            uses,
            folder,
            people,
        })
    }
}

/// The typed file path, made relative to the file root where it can be.
async fn file_path(conn: &mut PgConnection, input: &Input) -> Result<Option<String>, sqlx::Error> {
    let root = files::root(conn).await?;
    Ok(files::tidy(
        input.opt_text("file_path"),
        root.as_ref().map(|r| r.path.as_str()),
    ))
}

impl Stepped for Assets {
    async fn lock(conn: &mut PgConnection, id: Uuid) -> Result<Option<workflow::At>, sqlx::Error> {
        sqlx::query_as!(
            workflow::At,
            "SELECT workflow_id, state_id FROM assets WHERE pkid = $1 AND archived_at IS NULL FOR UPDATE",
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
            "UPDATE assets SET state_id = $2 WHERE pkid = $1",
            id,
            to_state_id
        )
        .execute(conn)
        .await?;
        Ok(())
    }
}
