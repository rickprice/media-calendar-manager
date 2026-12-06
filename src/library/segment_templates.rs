//! Segment templates: the calendar's segment library ('Standard intro', 'Sponsor read'), each
//! with its title, script, running time, editor project link and the assets it always uses.
//! Video templates build their rundown from them, and one can be dropped into any video on its
//! calendar as a new segment at the end of the rundown.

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

use super::{calendar_choices, segment_template_scope, SCREEN};
use crate::{
    access::{Access, Permission, Scope, Screen},
    audit::RequestMeta,
    auth::SignedIn,
    crud::{
        self,
        form::{Choice, Field, FieldKind, FormView, Input},
        list::{Column, Kind, ListDef},
        macros::{archive_row, markdown_fields},
        write::{self, Need},
        ListResource, PageContext, Record, Resource,
    },
    error::{render, AppError},
    gear::finish,
    planning::{can_add, can_open, choice, database_error, segments, video_choices, viewable},
    AppState,
};

pub struct SegmentTemplates;

pub fn routes() -> Router<AppState> {
    Router::new().route(
        &format!("{}/{{id}}/add-to-video", SegmentTemplates::PATH),
        post(add_to_video),
    )
}

static COLUMNS: [Column; 6] = [
    Column {
        key: "calendar",
        label: "Calendar",
        sql: "c.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "name",
        label: "Library segment",
        sql: "g.name",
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
        key: "title",
        label: "Segment title",
        sql: "g.title",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "seconds",
        label: "Seconds",
        sql: "g.planned_seconds",
        kind: Kind::Int,
        shown: true,
    },
    Column {
        key: "project_url",
        label: "Editor project",
        sql: "coalesce(g.project_url, '')",
        kind: Kind::Text,
        shown: false,
    },
];

static DEF: ListDef = ListDef {
    code: "segment_templates",
    title: "Segment templates",
    from: "segment_templates g
           JOIN calendars c ON c.pkid = g.calendar_id
           JOIN segment_kinds k ON k.pkid = g.kind_id",
    id: "g.pkid",
    live: Some("g.archived_at IS NULL AND c.archived_at IS NULL"),
    columns: &COLUMNS,
    sort: &[("calendar", false), ("name", false)],
};

static FIELDS: [Field; 7] = [
    Field {
        name: "calendar_id",
        label: "Calendar",
        kind: FieldKind::Choice,
        required: true,
        help: "Library segments belong to one calendar and can't move to another.",
    },
    Field {
        name: "name",
        label: "Name in the library",
        kind: FieldKind::Text(200),
        required: true,
        help: "Such as Standard intro, or Sponsor read.",
    },
    Field {
        name: "kind_id",
        label: "Kind",
        kind: FieldKind::Choice,
        required: true,
        help: "",
    },
    Field {
        name: "title",
        label: "Segment title",
        kind: FieldKind::Text(200),
        required: true,
        help: "The title each new segment gets.",
    },
    Field {
        name: "planned_seconds",
        label: "Planned seconds (optional)",
        kind: FieldKind::Int,
        required: false,
        help: "",
    },
    Field {
        name: "project_url",
        label: "Editor project (optional)",
        kind: FieldKind::Text(500),
        required: false,
        help: "A link or path to its editing project, such as a .kdenlive file. Copied too.",
    },
    Field {
        name: "script",
        label: "Script",
        kind: FieldKind::Markdown,
        required: false,
        help: "Markdown.",
    },
];

impl ListResource for SegmentTemplates {
    const PATH: &'static str = "/segment-templates";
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

struct AssetRow {
    pkid: Uuid,
    name: String,
    needed_before: String,
}

#[derive(Template)]
#[template(path = "library/segment_template.html")]
struct SegmentTemplatePage {
    title: String,
    path: &'static str,
    id: Uuid,
    form: FormView,
    has_diagram: bool,
    notice: Option<&'static str>,
    csrf_token: String,
    can_archive: bool,
    assets: Vec<AssetRow>,
    /// The videos it can be added to, when the person may add segments here.
    videos: Option<Vec<Choice>>,
}

impl Resource for SegmentTemplates {
    const NOUN: &'static str = "library segment";
    const FIELDS: &'static [Field] = &FIELDS;

    fn need(permission: Permission, scope: Scope) -> Need {
        Need::Screen(SCREEN, permission, scope)
    }

    async fn scope(conn: &mut PgConnection, id: Uuid) -> Result<Option<Scope>, sqlx::Error> {
        segment_template_scope(conn, Some(id)).await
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
        let kinds = sqlx::query!(
            "SELECT pkid, label FROM segment_kinds WHERE is_active ORDER BY sort_order"
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|k| choice(k.pkid, k.label))
        .collect();
        Ok(HashMap::from([
            (
                "calendar_id",
                calendar_choices(conn, &viewable(access, SCREEN)).await?,
            ),
            ("kind_id", kinds),
        ]))
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT name, calendar_id::text AS "calendar_id!", kind_id::text AS "kind_id!",
                      title, coalesce(planned_seconds::text, '') AS "planned_seconds!",
                      coalesce(project_url, '') AS "project_url!", script
                 FROM segment_templates WHERE pkid = $1 AND archived_at IS NULL"#,
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.name.clone(),
            values: HashMap::from([
                ("calendar_id".into(), r.calendar_id),
                ("name".into(), r.name),
                ("kind_id".into(), r.kind_id),
                ("title".into(), r.title),
                ("planned_seconds".into(), r.planned_seconds),
                ("project_url".into(), r.project_url),
                ("script".into(), r.script),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar!(
            "INSERT INTO segment_templates (calendar_id, name, kind_id, title, planned_seconds,
                                            project_url, script)
             VALUES ($1, $2, $3, $4, $5, $6, $7)
             RETURNING pkid",
            input.id("calendar_id"),
            input.text("name"),
            input.id("kind_id"),
            input.text("title"),
            input.int("planned_seconds"),
            input.opt_text("project_url"),
            input.text("script"),
        )
        .fetch_one(conn)
        .await
    }

    /// The calendar never changes, so access always follows the stored row.
    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE segment_templates
                SET name = $2, kind_id = $3, title = $4, planned_seconds = $5, project_url = $6,
                    script = $7
              WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.text("name"),
            input.id("kind_id"),
            input.text("title"),
            input.int("planned_seconds"),
            input.opt_text("project_url"),
            input.text("script"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    archive_row!("segment_templates");

    fn explain(constraint: &str) -> Option<&'static str> {
        Some(match constraint {
            "segment_templates_name_unique" => {
                "That calendar's library already has a segment with that name."
            }
            "segment_templates_planned_seconds_ok" => "Running time can't be negative.",
            "segments_video_on_calendar" => "Pick a video on the library segment's calendar.",
            _ => return None,
        })
    }

    markdown_fields!("segment_templates", "script");

    async fn page(ctx: PageContext<'_>) -> Result<Response, AppError> {
        let mut conn = ctx.pool.acquire().await?;
        let access = &ctx.signed_in.access;
        let Scope::Calendar(calendar_id) = ctx.scope else {
            return Err(AppError::NotFound);
        };
        let assets = sqlx::query!(
            r#"SELECT x.pkid, a.name, x.needed_before::text AS "needed_before!"
                 FROM segment_template_assets x JOIN assets a ON a.pkid = x.asset_id
                WHERE x.segment_template_id = $1 AND x.archived_at IS NULL AND a.archived_at IS NULL
                ORDER BY x.position"#,
            ctx.id
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|r| AssetRow {
            pkid: r.pkid,
            name: r.name,
            needed_before: r.needed_before,
        })
        .collect();
        let videos = if access.allows(Screen::Segments, Permission::Insert, ctx.scope) {
            Some(
                video_choices(
                    &mut conn,
                    &crate::access::Calendars::Only(vec![calendar_id]),
                )
                .await?,
            )
        } else {
            None
        };
        render(SegmentTemplatePage {
            title: ctx.record.title,
            path: Self::PATH,
            id: ctx.id,
            has_diagram: ctx.form.has_diagram(),
            form: ctx.form,
            notice: ctx.notice,
            csrf_token: ctx.csrf_token.to_string(),
            can_archive: access.allows(SCREEN, Permission::Delete, ctx.scope),
            assets,
            videos,
        })
    }
}

#[derive(Debug, Deserialize)]
pub struct AddForm {
    pub csrf_token: String,
    pub video_id: Uuid,
}

/// Drops a library segment into a video on its calendar, as a new segment at the end of the
/// rundown with the assets it always uses: Templates view and Rundown insert there.
async fn add_to_video(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    Form(form): Form<AddForm>,
) -> Result<Response, AppError> {
    let scope = crud::stored_scope::<SegmentTemplates>(&state.pool, id).await?;
    if !signed_in.access.allows(SCREEN, Permission::View, scope) {
        return Err(AppError::Forbidden);
    }
    let mut tx = write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        &form.csrf_token,
        Need::Screen(Screen::Segments, Permission::Insert, scope),
    )
    .await?;
    let outcome = async {
        let at = workflow::start(&mut tx, &segments::KIND, None, None)
            .await
            .map_err(database_error)?;
        let segment = sqlx::query_scalar!(
            "INSERT INTO segments (calendar_id, video_id, position, title, kind_id,
                                   planned_seconds, project_url, workflow_id, state_id, script)
             SELECT g.calendar_id, v.pkid,
                    coalesce((SELECT max(position) FROM segments
                               WHERE video_id = v.pkid AND archived_at IS NULL), 0) + 1,
                    g.title, g.kind_id, g.planned_seconds, g.project_url, $3, $4, g.script
               FROM segment_templates g, videos v
              WHERE g.pkid = $1 AND v.pkid = $2 AND v.archived_at IS NULL
             RETURNING pkid",
            id,
            form.video_id,
            at.workflow_id,
            at.state_id,
        )
        .fetch_optional(&mut *tx)
        .await?;
        let Some(segment) = segment else {
            return Ok(Err("Pick a video.".to_string()));
        };
        sqlx::query!(
            "INSERT INTO segment_assets (calendar_id, segment_id, asset_id, notes, needed_before,
                                         position)
             SELECT x.calendar_id, $2, x.asset_id, x.notes, x.needed_before, x.position
               FROM segment_template_assets x JOIN assets a ON a.pkid = x.asset_id
              WHERE x.segment_template_id = $1 AND x.archived_at IS NULL AND a.archived_at IS NULL",
            id,
            segment
        )
        .execute(&mut *tx)
        .await?;
        Ok(Ok(()))
    }
    .await;
    finish::<SegmentTemplates>(&state.pool, &signed_in, &form.csrf_token, id, tx, outcome).await
}
