//! The rundown: a video's segments in order, each with its own workflow (Scripted, Recorded,
//! Edited, Final, or Cut). The Rundown screen governs them, on the video's calendar.

use std::collections::HashMap;

use askama::Template;
use axum::{
    extract::{Path, State},
    response::Response,
    routing::post,
    Form, Router,
};
use sqlx::{PgConnection, Postgres, QueryBuilder};
use tower_sessions::Session;
use uuid::Uuid;

use super::{
    can_add, can_open, database_error,
    steps::{self, StageView, StepForm},
    video_choices, video_scope, viewable, workflow_choices,
};
use crate::{
    access::{Access, Permission, Scope, Screen},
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
    AppState,
};

pub struct Segments;

pub const KIND: workflow::Kind = workflow::Kind("segment");
const SCREEN: Screen = Screen::Segments;

pub fn routes() -> Router<AppState> {
    Router::new().route(&format!("{}/{{id}}/step", Segments::PATH), post(step))
}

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
        shown: true,
    },
    Column {
        key: "position",
        label: "#",
        sql: "g.position",
        kind: Kind::Int,
        shown: true,
    },
    Column {
        key: "title",
        label: "Segment",
        sql: "g.title",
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
        key: "planned_seconds",
        label: "Seconds",
        sql: "g.planned_seconds",
        kind: Kind::Int,
        shown: true,
    },
    Column {
        key: "project_url",
        label: "Project",
        sql: "g.project_url",
        kind: Kind::Text,
        shown: false,
    },
];

static DEF: ListDef = ListDef {
    code: "segments",
    title: "Rundown",
    from: "segments g
           JOIN videos v ON v.pkid = g.video_id
           JOIN series s ON s.pkid = v.series_id
           JOIN calendars c ON c.pkid = g.calendar_id
           JOIN segment_kinds k ON k.pkid = g.kind_id
           JOIN workflow_state_usage u ON u.workflow_id = g.workflow_id AND u.state_id = g.state_id
           JOIN workflow_states ws ON ws.pkid = g.state_id",
    id: "g.pkid",
    live: Some(
        "g.archived_at IS NULL AND v.archived_at IS NULL AND s.archived_at IS NULL
         AND c.archived_at IS NULL",
    ),
    columns: &COLUMNS,
    sort: &[("video", false), ("position", false)],
};

static FIELDS: [Field; 8] = [
    Field {
        name: "video_id",
        label: "Video",
        kind: FieldKind::Choice,
        required: true,
        help: "",
    },
    Field {
        name: "position",
        label: "Position",
        kind: FieldKind::Int,
        required: true,
        help: "Its place in the rundown, from 1.",
    },
    Field {
        name: "title",
        label: "Title",
        kind: FieldKind::Text(200),
        required: true,
        help: "",
    },
    Field {
        name: "kind_id",
        label: "Kind",
        kind: FieldKind::Choice,
        required: true,
        help: "",
    },
    Field {
        name: "planned_seconds",
        label: "Planned length in seconds (optional)",
        kind: FieldKind::Int,
        required: false,
        help: "",
    },
    Field {
        name: "project_url",
        label: "Editor project (optional)",
        kind: FieldKind::Text(500),
        required: false,
        help: "A link or path to its project, such as a .kdenlive file.",
    },
    Field {
        name: "workflow_id",
        label: "Workflow (optional)",
        kind: FieldKind::Choice,
        required: false,
        help: "Empty: the default for a new segment, or the one it is on now.",
    },
    Field {
        name: "script",
        label: "Script",
        kind: FieldKind::Markdown,
        required: false,
        help: "Markdown.",
    },
];

impl ListResource for Segments {
    const PATH: &'static str = "/segments";
    const DEF: &'static ListDef = &DEF;

    fn can_view(access: &Access) -> bool {
        can_open(access, SCREEN)
    }

    fn can_insert(access: &Access) -> bool {
        can_add(access, SCREEN)
    }

    fn restrict(access: &Access, qb: &mut QueryBuilder<Postgres>) {
        viewable(access, SCREEN).restrict("g.calendar_id", qb);
    }
}

#[derive(Template)]
#[template(path = "planning/segment.html")]
struct SegmentPage {
    title: String,
    path: &'static str,
    id: Uuid,
    form: FormView,
    has_diagram: bool,
    notice: Option<&'static str>,
    csrf_token: String,
    video_id: Uuid,
    video: String,
    stage: StageView,
    can_step: bool,
    can_archive: bool,
    /// The segment's assets in their order, when the viewer can open the Assets screen there.
    assets: Option<Vec<SegmentAssetRow>>,
    can_add_asset: bool,
}

/// One asset the segment uses, at its place.
struct SegmentAssetRow {
    pkid: Uuid,
    position: i32,
    name: String,
    kind: String,
    has_file: bool,
}

impl Resource for Segments {
    const NOUN: &'static str = "segment";
    const FIELDS: &'static [Field] = &FIELDS;

    fn need(permission: Permission, scope: Scope) -> Need {
        Need::Screen(SCREEN, permission, scope)
    }

    async fn scope(conn: &mut PgConnection, id: Uuid) -> Result<Option<Scope>, sqlx::Error> {
        let video = sqlx::query_scalar!(
            "SELECT video_id FROM segments WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .fetch_optional(&mut *conn)
        .await?;
        video_scope(conn, video).await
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
        let kinds = sqlx::query!(
            "SELECT pkid, label FROM segment_kinds WHERE is_active ORDER BY sort_order"
        )
        .fetch_all(&mut *conn)
        .await?;
        Ok(HashMap::from([
            (
                "video_id",
                video_choices(&mut *conn, &viewable(access, SCREEN)).await?,
            ),
            (
                "kind_id",
                kinds
                    .into_iter()
                    .map(|k| super::choice(k.pkid, k.label))
                    .collect(),
            ),
            ("workflow_id", workflow_choices(conn, KIND).await?),
        ]))
    }

    /// A new segment goes after the video's last one.
    async fn follow_on(
        conn: &mut PgConnection,
        values: &mut HashMap<String, String>,
    ) -> Result<(), sqlx::Error> {
        let Some(video) = values.get("video_id").and_then(|v| v.parse::<Uuid>().ok()) else {
            return Ok(());
        };
        if values.get("position").is_some_and(|p| !p.is_empty()) {
            return Ok(());
        }
        let next = sqlx::query_scalar!(
            r#"SELECT coalesce(max(position), 0) + 1 AS "next!"
                 FROM segments WHERE video_id = $1 AND archived_at IS NULL"#,
            video
        )
        .fetch_one(conn)
        .await?;
        values.insert("position".into(), next.to_string());
        Ok(())
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT title, video_id::text AS "video_id!", position::text AS "position!",
                      kind_id::text AS "kind_id!",
                      coalesce(planned_seconds::text, '') AS "planned_seconds!",
                      coalesce(project_url, '') AS "project_url!",
                      workflow_id::text AS "workflow_id!", script
                 FROM segments WHERE pkid = $1 AND archived_at IS NULL"#,
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.title.clone(),
            values: HashMap::from([
                ("video_id".into(), r.video_id),
                ("position".into(), r.position),
                ("title".into(), r.title),
                ("kind_id".into(), r.kind_id),
                ("planned_seconds".into(), r.planned_seconds),
                ("project_url".into(), r.project_url),
                ("workflow_id".into(), r.workflow_id),
                ("script".into(), r.script),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        let at = workflow::start(&mut *conn, &KIND, input.id("workflow_id"), None)
            .await
            .map_err(database_error)?;
        sqlx::query_scalar!(
            "INSERT INTO segments (calendar_id, video_id, position, title, kind_id,
                                   planned_seconds, project_url, workflow_id, state_id, script)
             SELECT v.calendar_id, v.pkid, $2, $3, $4, $5, $6, $7, $8, $9
               FROM videos v WHERE v.pkid = $1
             RETURNING pkid",
            input.id("video_id"),
            input.int("position"),
            input.text("title"),
            input.id("kind_id"),
            input.int("planned_seconds"),
            input.opt_text("project_url"),
            at.workflow_id,
            at.state_id,
            input.text("script"),
        )
        .fetch_one(conn)
        .await
    }

    /// The calendar never changes here, so the database refuses a video on another calendar.
    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE segments
                SET video_id = $2, position = $3, title = $4, kind_id = $5, planned_seconds = $6,
                    project_url = $7, workflow_id = coalesce($8, workflow_id), script = $9
              WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.id("video_id"),
            input.int("position"),
            input.text("title"),
            input.id("kind_id"),
            input.int("planned_seconds"),
            input.opt_text("project_url"),
            input.id("workflow_id"),
            input.text("script"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    async fn archive(conn: &mut PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
        let done = sqlx::query!(
            "UPDATE segments SET archived_at = now() WHERE pkid = $1 AND archived_at IS NULL",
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
        if field != "script" {
            return Ok(None);
        }
        sqlx::query_scalar!(
            "SELECT script FROM segments WHERE pkid = $1 AND archived_at IS NULL FOR UPDATE",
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
        if field == "script" {
            sqlx::query!("UPDATE segments SET script = $2 WHERE pkid = $1", id, text)
                .execute(conn)
                .await?;
        }
        Ok(())
    }

    async fn page(ctx: PageContext<'_>) -> Result<Response, AppError> {
        let mut conn = ctx.pool.acquire().await?;
        let g = sqlx::query!(
            "SELECT g.video_id, v.working_title, g.calendar_id, g.workflow_id, g.state_id
               FROM segments g JOIN videos v ON v.pkid = g.video_id
              WHERE g.pkid = $1",
            ctx.id
        )
        .fetch_one(&mut *conn)
        .await?;
        let stage = steps::stage_view(
            &mut conn,
            &workflow::At {
                workflow_id: g.workflow_id,
                state_id: g.state_id,
            },
        )
        .await?;
        let access = &ctx.signed_in.access;
        let scope = Scope::Calendar(g.calendar_id);
        let assets = if access.allows(Screen::Assets, Permission::View, scope) {
            Some(
                sqlx::query!(
                    r#"SELECT x.pkid, x.position, a.name, k.label AS kind,
                              a.file_path IS NOT NULL AS "has_file!"
                         FROM segment_assets x
                         JOIN assets a ON a.pkid = x.asset_id AND a.archived_at IS NULL
                         JOIN asset_kinds k ON k.pkid = a.kind_id
                        WHERE x.segment_id = $1 AND x.archived_at IS NULL
                        ORDER BY x.position"#,
                    ctx.id
                )
                .fetch_all(&mut *conn)
                .await?
                .into_iter()
                .map(|r| SegmentAssetRow {
                    pkid: r.pkid,
                    position: r.position,
                    name: r.name,
                    kind: r.kind,
                    has_file: r.has_file,
                })
                .collect(),
            )
        } else {
            None
        };
        render(SegmentPage {
            title: ctx.record.title,
            path: Self::PATH,
            id: ctx.id,
            has_diagram: ctx.form.has_diagram(),
            form: ctx.form,
            notice: ctx.notice,
            csrf_token: ctx.csrf_token.to_string(),
            video_id: g.video_id,
            video: g.working_title,
            stage,
            can_step: access.allows(SCREEN, Permission::Modify, scope),
            can_archive: access.allows(SCREEN, Permission::Delete, scope),
            assets,
            can_add_asset: access.allows(Screen::Assets, Permission::Insert, scope),
        })
    }
}

pub fn explain(constraint: &str) -> Option<&'static str> {
    Some(match constraint {
        "segments_position_unique" => "That video already has a segment at that position.",
        "segments_position_ok" => "Positions start at 1.",
        "segments_video_on_calendar" => "A segment can only move to a video on its own calendar.",
        _ => return None,
    })
}

/// Moves a segment one step along its workflow.
async fn step(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    Form(form): Form<StepForm>,
) -> Result<Response, AppError> {
    let scope = crud::stored_scope::<Segments>(&state.pool, id).await?;
    let mut tx = write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        &form.csrf_token,
        Need::Screen(SCREEN, Permission::Modify, scope),
    )
    .await?;
    let at = sqlx::query_as!(
        workflow::At,
        "SELECT workflow_id, state_id FROM segments WHERE pkid = $1 AND archived_at IS NULL FOR UPDATE",
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;
    match workflow::check_step(&mut tx, &at, form.to_state_id).await {
        Ok(()) => {}
        Err(workflow::Error::Refused(message)) => {
            drop(tx);
            return crud::record_page::<Segments>(
                &state.pool,
                &signed_in,
                &form.csrf_token,
                id,
                None,
                Some(message),
            )
            .await;
        }
        Err(err) => return Err(err.into()),
    }
    let result = async {
        sqlx::query!(
            "UPDATE segments SET state_id = $2 WHERE pkid = $1",
            id,
            form.to_state_id
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await
    }
    .await;
    crud::after_action::<Segments>(
        &state.pool,
        &signed_in,
        &form.csrf_token,
        id,
        result,
        explain,
    )
    .await
}
