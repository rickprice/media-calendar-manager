//! Video templates: format, workflow, brief and script, with a rundown of library segments,
//! the assets the video always uses, milestones, kits and publishing defaults (see [`super::parts`]).
//! Its page makes a new video from it; a video's page saves it as a new template.

use std::collections::HashMap;

use askama::Template;
use axum::{
    extract::{Path, State},
    response::{IntoResponse, Redirect, Response},
    routing::post,
    Form, Router,
};
use chrono::NaiveDateTime;
use serde::Deserialize;
use sqlx::{PgConnection, Postgres, QueryBuilder};
use tower_sessions::Session;
use uuid::Uuid;

use super::{calendar_choices, copy, format_choices, template_scope, SCREEN};
use crate::{
    access::{Access, Permission, Scope, Screen},
    audit::RequestMeta,
    auth::SignedIn,
    crud::{
        self,
        form::{Choice, Field, FieldKind, FormView, Input},
        list::{Column, Kind, ListDef},
        macros::markdown_fields,
        write::{self, Need},
        ListResource, PageContext, Record, Resource,
    },
    error::{render, AppError},
    planning::{can_add, can_open, choice, videos, viewable, workflow_choices},
    AppState,
};

pub struct VideoTemplates;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            &format!("{}/{{id}}/new-video", VideoTemplates::PATH),
            post(new_video),
        )
        .route(
            &format!("{}/{{id}}/save-as-template", videos::Videos::PATH),
            post(save_as_template),
        )
}

static COLUMNS: [Column; 7] = [
    Column {
        key: "calendar",
        label: "Calendar",
        sql: "c.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "name",
        label: "Template",
        sql: "t.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "format",
        label: "Format",
        sql: "f.label",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "workflow",
        label: "Workflow",
        sql: "w.name || ' v' || w.version",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "segments",
        label: "Segments",
        sql: "(SELECT count(*) FROM video_template_segments r
                WHERE r.video_template_id = t.pkid AND r.archived_at IS NULL)",
        kind: Kind::Int,
        shown: true,
    },
    Column {
        key: "milestones",
        label: "Milestones",
        sql: "(SELECT count(*) FROM milestone_templates m
                WHERE m.video_template_id = t.pkid AND m.archived_at IS NULL)",
        kind: Kind::Int,
        shown: false,
    },
    Column {
        key: "brief",
        label: "Brief",
        sql: "t.brief",
        kind: Kind::Text,
        shown: false,
    },
];

static DEF: ListDef = ListDef {
    code: "video_templates",
    title: "Video templates",
    from: "video_templates t
           JOIN calendars c ON c.pkid = t.calendar_id
           JOIN video_formats f ON f.pkid = t.format_id
           JOIN workflows w ON w.pkid = t.workflow_id",
    id: "t.pkid",
    live: Some("t.archived_at IS NULL AND c.archived_at IS NULL"),
    columns: &COLUMNS,
    sort: &[("calendar", false), ("name", false)],
};

static FIELDS: [Field; 6] = [
    Field {
        name: "calendar_id",
        label: "Calendar",
        kind: FieldKind::Choice,
        required: true,
        help: "Templates belong to one calendar and can't move to another.",
    },
    Field {
        name: "name",
        label: "Name",
        kind: FieldKind::Text(200),
        required: true,
        help: "Such as Weekly episode, or Product review short.",
    },
    Field {
        name: "format_id",
        label: "Format",
        kind: FieldKind::Choice,
        required: true,
        help: "",
    },
    Field {
        name: "workflow_id",
        label: "Workflow",
        kind: FieldKind::Choice,
        required: true,
        help: "The workflow its videos start on, such as Short for Shorts.",
    },
    Field {
        name: "brief",
        label: "Brief",
        kind: FieldKind::Markdown,
        required: false,
        help: "Markdown. Copied into each new video.",
    },
    Field {
        name: "script",
        label: "Script",
        kind: FieldKind::Markdown,
        required: false,
        help: "Markdown. Copied into each new video.",
    },
];

impl ListResource for VideoTemplates {
    const PATH: &'static str = "/video-templates";
    const DEF: &'static ListDef = &DEF;

    fn can_view(access: &Access) -> bool {
        can_open(access, SCREEN)
    }

    fn can_insert(access: &Access) -> bool {
        can_add(access, SCREEN)
    }

    fn restrict(access: &Access, qb: &mut QueryBuilder<Postgres>) {
        viewable(access, SCREEN).restrict("t.calendar_id", qb);
    }
}

pub fn explain(constraint: &str) -> Option<&'static str> {
    Some(match constraint {
        "video_templates_name_unique" => "That calendar already has a video template with that name.",
        "segment_templates_name_unique" => {
            "That calendar already has library segments named after a template with that name. Pick another name."
        }
        "video_templates_workflow_is_video" => "Pick a video workflow.",
        "videos_episode_unique" => "That series already has a video with that episode number.",
        "videos_episode_number_ok" => "Episode numbers start at 1.",
        _ => return None,
    })
}

struct RundownRow {
    pkid: Uuid,
    position: i32,
    segment_id: Uuid,
    name: String,
    kind: String,
    seconds: String,
}

struct PartRow {
    pkid: Uuid,
    name: String,
    detail: String,
}

#[derive(Template)]
#[template(path = "library/video_template.html")]
struct TemplatePage {
    title: String,
    path: &'static str,
    id: Uuid,
    form: FormView,
    has_diagram: bool,
    notice: Option<&'static str>,
    csrf_token: String,
    can_archive: bool,
    rundown: Vec<RundownRow>,
    assets: Vec<PartRow>,
    milestones: Vec<PartRow>,
    kits: Vec<PartRow>,
    publishing: Vec<PartRow>,
    /// The series a new video can go in, when the person may add videos here.
    series: Option<Vec<Choice>>,
}

impl Resource for VideoTemplates {
    const NOUN: &'static str = "video template";
    const FIELDS: &'static [Field] = &FIELDS;

    fn need(permission: Permission, scope: Scope) -> Need {
        Need::Screen(SCREEN, permission, scope)
    }

    async fn scope(conn: &mut PgConnection, id: Uuid) -> Result<Option<Scope>, sqlx::Error> {
        template_scope(conn, Some(id)).await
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
        Ok(HashMap::from([
            (
                "calendar_id",
                calendar_choices(&mut *conn, &viewable(access, SCREEN)).await?,
            ),
            ("format_id", format_choices(&mut *conn).await?),
            ("workflow_id", workflow_choices(conn, videos::KIND).await?),
        ]))
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT name, calendar_id::text AS "calendar_id!", format_id::text AS "format_id!",
                      workflow_id::text AS "workflow_id!", brief, script
                 FROM video_templates WHERE pkid = $1 AND archived_at IS NULL"#,
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.name.clone(),
            values: HashMap::from([
                ("calendar_id".into(), r.calendar_id),
                ("name".into(), r.name),
                ("format_id".into(), r.format_id),
                ("workflow_id".into(), r.workflow_id),
                ("brief".into(), r.brief),
                ("script".into(), r.script),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar!(
            "INSERT INTO video_templates (calendar_id, name, format_id, workflow_id, brief, script)
             VALUES ($1, $2, $3, $4, $5, $6)
             RETURNING pkid",
            input.id("calendar_id"),
            input.text("name"),
            input.id("format_id"),
            input.id("workflow_id"),
            input.text("brief"),
            input.text("script"),
        )
        .fetch_one(conn)
        .await
    }

    /// The calendar never changes, so access always follows the stored row.
    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE video_templates
                SET name = $2, format_id = $3, workflow_id = $4, brief = $5, script = $6
              WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.text("name"),
            input.id("format_id"),
            input.id("workflow_id"),
            input.text("brief"),
            input.text("script"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    async fn archive(conn: &mut PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
        let done = sqlx::query!(
            "UPDATE video_templates SET archived_at = now() WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .execute(conn)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    fn explain(constraint: &str) -> Option<&'static str> {
        explain(constraint)
    }

    markdown_fields!("video_templates", "brief", "script");

    async fn page(ctx: PageContext<'_>) -> Result<Response, AppError> {
        let mut conn = ctx.pool.acquire().await?;
        let access = &ctx.signed_in.access;
        let Scope::Calendar(calendar_id) = ctx.scope else {
            return Err(AppError::NotFound);
        };
        let rundown = sqlx::query!(
            r#"SELECT r.pkid, r.position, g.pkid AS segment_id, g.name, k.label AS kind,
                      coalesce(g.planned_seconds::text, '') AS "seconds!"
                 FROM video_template_segments r
                 JOIN segment_templates g ON g.pkid = r.segment_template_id
                 JOIN segment_kinds k ON k.pkid = g.kind_id
                WHERE r.video_template_id = $1 AND r.archived_at IS NULL AND g.archived_at IS NULL
                ORDER BY r.position"#,
            ctx.id
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|r| RundownRow {
            pkid: r.pkid,
            position: r.position,
            segment_id: r.segment_id,
            name: r.name,
            kind: r.kind,
            seconds: r.seconds,
        })
        .collect();
        let part = |pkid, name, detail| PartRow { pkid, name, detail };
        let assets = sqlx::query!(
            r#"SELECT x.pkid, a.name, x.needed_before::text || ' before finish' AS "detail!"
                 FROM video_template_assets x JOIN assets a ON a.pkid = x.asset_id
                WHERE x.video_template_id = $1 AND x.archived_at IS NULL AND a.archived_at IS NULL
                ORDER BY x.needed_before DESC, lower(a.name)"#,
            ctx.id
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|r| part(r.pkid, r.name, r.detail))
        .collect();
        let milestones = sqlx::query!(
            r#"SELECT pkid, name, before_finish::text || ' before finish' AS "detail!"
                 FROM milestone_templates
                WHERE video_template_id = $1 AND archived_at IS NULL
                ORDER BY before_finish DESC, lower(name)"#,
            ctx.id
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|r| part(r.pkid, r.name, r.detail))
        .collect();
        let kits = sqlx::query!(
            r#"SELECT x.pkid, p.name, '' AS "detail!"
                 FROM video_template_kits x JOIN package_templates p ON p.pkid = x.package_template_id
                WHERE x.video_template_id = $1 AND x.archived_at IS NULL AND p.archived_at IS NULL
                ORDER BY lower(p.name)"#,
            ctx.id
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|r| part(r.pkid, r.name, r.detail))
        .collect();
        let publishing = sqlx::query!(
            r#"SELECT x.pkid, ch.name,
                      v.label || CASE WHEN x.is_premiere THEN ', premiere' ELSE '' END
                        || coalesce(', titled ' || x.title, '') AS "detail!"
                 FROM publication_templates x
                 JOIN channels ch ON ch.pkid = x.channel_id
                 JOIN visibilities v ON v.pkid = x.visibility_id
                WHERE x.video_template_id = $1 AND x.archived_at IS NULL AND ch.archived_at IS NULL
                ORDER BY ch.is_primary DESC, lower(ch.name)"#,
            ctx.id
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|r| part(r.pkid, r.name, r.detail))
        .collect();
        let series = if access.allows(Screen::Videos, Permission::Insert, ctx.scope) {
            Some(series_choices(&mut conn, calendar_id).await?)
        } else {
            None
        };
        render(TemplatePage {
            title: ctx.record.title,
            path: Self::PATH,
            id: ctx.id,
            has_diagram: ctx.form.has_diagram(),
            form: ctx.form,
            notice: ctx.notice,
            csrf_token: ctx.csrf_token.to_string(),
            can_archive: access.allows(SCREEN, Permission::Delete, ctx.scope),
            rundown,
            assets,
            milestones,
            kits,
            publishing,
            series,
        })
    }
}

/// The live series on calendar `calendar_id`, by title.
pub async fn series_choices(
    conn: &mut PgConnection,
    calendar_id: Uuid,
) -> Result<Vec<Choice>, sqlx::Error> {
    Ok(sqlx::query!(
        "SELECT pkid, title FROM series
          WHERE calendar_id = $1 AND archived_at IS NULL ORDER BY lower(title)",
        calendar_id
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|s| choice(s.pkid, s.title))
    .collect())
}

/// Reads a clock time as a datetime-local input sends it ('2027-01-05T10:00'), or as typed
/// ('2027-01-05 10:00').
pub fn parse_local(text: &str) -> Option<NaiveDateTime> {
    let text = text.trim();
    [
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M:%S",
    ]
    .iter()
    .find_map(|f| NaiveDateTime::parse_from_str(text, f).ok())
}

#[derive(Debug, Deserialize)]
pub struct NewVideoForm {
    pub csrf_token: String,
    pub series_id: Uuid,
    pub working_title: String,
    #[serde(default)]
    pub episode_number: String,
    pub release_local: String,
}

/// Makes a new video from a template: Templates view and Videos insert on its calendar. The
/// series must be on the same calendar.
async fn new_video(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    Form(form): Form<NewVideoForm>,
) -> Result<Response, AppError> {
    let scope = crud::stored_scope::<VideoTemplates>(&state.pool, id).await?;
    if !signed_in.access.allows(SCREEN, Permission::View, scope) {
        return Err(AppError::Forbidden);
    }
    let refuse = |message: &str| {
        crud::record_page::<VideoTemplates>(
            &state.pool,
            &signed_in,
            &form.csrf_token,
            id,
            None,
            Some(message.to_string()),
        )
    };
    let title = form.working_title.trim();
    let Some(release) = parse_local(&form.release_local) else {
        return refuse("Give the release date and time.").await;
    };
    if title.is_empty() {
        return refuse("Give the new video a working title.").await;
    }
    let episode = match form.episode_number.trim() {
        "" => None,
        n => match n.parse::<i32>() {
            Ok(n) => Some(n),
            Err(_) => return refuse("Episode numbers are whole numbers.").await,
        },
    };
    let mut tx = write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        &form.csrf_token,
        Need::Screen(Screen::Videos, Permission::Insert, scope),
    )
    .await?;
    let made = copy::new_video(&mut tx, id, form.series_id, title, episode, release).await;
    let result = match made {
        Ok(Some(video)) => tx.commit().await.map(|()| video),
        Ok(None) => {
            drop(tx);
            return refuse("Pick a series on the template's calendar.").await;
        }
        Err(err) => Err(err),
    };
    match result {
        Ok(video) => Ok(
            Redirect::to(&format!("{}/{video}?notice=saved", videos::Videos::PATH)).into_response(),
        ),
        Err(err) => match write::refusal_message(&err, explain) {
            Some(message) => refuse(&message).await,
            None => Err(err.into()),
        },
    }
}

#[derive(Debug, Deserialize)]
pub struct SaveAsForm {
    pub csrf_token: String,
    pub name: String,
}

/// Saves a video as a new template on its calendar: Videos view and Templates insert there.
async fn save_as_template(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    Form(form): Form<SaveAsForm>,
) -> Result<Response, AppError> {
    let scope = crud::stored_scope::<videos::Videos>(&state.pool, id).await?;
    if !signed_in
        .access
        .allows(Screen::Videos, Permission::View, scope)
    {
        return Err(AppError::Forbidden);
    }
    let refuse = |message: String| {
        crud::record_page::<videos::Videos>(
            &state.pool,
            &signed_in,
            &form.csrf_token,
            id,
            None,
            Some(message),
        )
    };
    let name = form.name.trim();
    if name.is_empty() || name.chars().count() > 200 {
        return refuse("Give the template a name of up to 200 characters.".into()).await;
    }
    let mut tx = write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        &form.csrf_token,
        Need::Screen(SCREEN, Permission::Insert, scope),
    )
    .await?;
    let result = match copy::save_as_template(&mut tx, id, name).await {
        Ok(template) => tx.commit().await.map(|()| template),
        Err(err) => Err(err),
    };
    match result {
        Ok(template) => Ok(Redirect::to(&format!(
            "{}/{template}?notice=saved",
            VideoTemplates::PATH
        ))
        .into_response()),
        Err(err) => match write::refusal_message(&err, explain) {
            Some(message) => refuse(message).await,
            None => Err(err.into()),
        },
    }
}
