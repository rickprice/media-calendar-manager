//! Videos: one slot each, in a series. A video's one stored plan date is its release, a clock
//! time on the series' clock (its time zone); its page shows when it goes live and must be uploaded
//! on each channel, its finish, its rundown and its milestones, all worked out from that.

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
    can_add, can_open, database_error, on, publications,
    steps::{self, StageView, StepForm},
    viewable, workflow_choices,
};
use crate::{
    access::{Access, Permission, Scope, Screen},
    admin::{INPUT_TIME, SHOW_TIME},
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
    folders::{self, Owner},
    AppState,
};

pub struct Videos;

pub const KIND: workflow::Kind = workflow::Kind("video");
const SCREEN: Screen = Screen::Videos;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(&format!("{}/{{id}}/step", Videos::PATH), post(step))
        .route(
            &format!("{}/{{id}}/starter-project", Videos::PATH),
            post(super::starter::make),
        )
        .route(
            &format!("{}/{{id}}/sync-project", Videos::PATH),
            post(crate::project_sync::sync_now),
        )
}

static COLUMNS: [Column; 12] = [
    Column {
        key: "calendar",
        label: "Calendar",
        sql: "c.name",
        kind: Kind::Text,
        shown: false,
    },
    Column {
        key: "series",
        label: "Series",
        sql: "s.title",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "episode_number",
        label: "#",
        sql: "v.episode_number",
        kind: Kind::Int,
        shown: true,
    },
    Column {
        key: "working_title",
        label: "Working title",
        sql: "v.working_title",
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
        key: "release_at",
        label: "Release",
        sql: "v.release_at",
        kind: Kind::Time,
        shown: true,
    },
    Column {
        key: "release_local",
        label: "Release (series clock)",
        sql: "to_char(v.release_local, 'YYYY-MM-DD HH24:MI') || ' ' || tz.code",
        kind: Kind::Text,
        shown: false,
    },
    Column {
        key: "finish_at",
        label: "Finish",
        sql: "v.finish_at",
        kind: Kind::Time,
        shown: true,
    },
    Column {
        key: "channel",
        label: "Primary channel",
        sql: "pc.name",
        kind: Kind::Text,
        shown: false,
    },
    Column {
        key: "format",
        label: "Format",
        sql: "f.label",
        kind: Kind::Text,
        shown: false,
    },
    Column {
        key: "workflow",
        label: "Workflow",
        sql: "w.name || ' v' || w.version",
        kind: Kind::Text,
        shown: false,
    },
    Column {
        key: "brief",
        label: "Brief",
        sql: "v.brief",
        kind: Kind::Text,
        shown: false,
    },
];

static DEF: ListDef = ListDef {
    code: "videos",
    title: "Videos",
    from: "planned_videos v
           JOIN series s ON s.pkid = v.series_id
           JOIN calendars c ON c.pkid = v.calendar_id
           JOIN channels pc ON pc.pkid = v.primary_channel_id
           JOIN time_zones tz ON tz.pkid = s.time_zone_id
           JOIN video_formats f ON f.pkid = v.format_id
           JOIN workflows w ON w.pkid = v.workflow_id
           JOIN workflow_state_usage u ON u.workflow_id = v.workflow_id AND u.state_id = v.state_id
           JOIN workflow_states ws ON ws.pkid = v.state_id",
    id: "v.pkid",
    live: Some("v.archived_at IS NULL AND s.archived_at IS NULL AND c.archived_at IS NULL"),
    columns: &COLUMNS,
    sort: &[("release_at", false), ("series", false)],
};

static FIELDS: [Field; 9] = [
    Field {
        name: "series_id",
        label: "Series",
        kind: FieldKind::Choice,
        required: true,
        help: "A video can move to another series on the same calendar.",
    },
    Field {
        name: "episode_number",
        label: "Episode number (optional)",
        kind: FieldKind::Int,
        required: false,
        help: "",
    },
    Field {
        name: "working_title",
        label: "Working title",
        kind: FieldKind::Text(200),
        required: true,
        help: "",
    },
    Field {
        name: "release_local",
        label: "Release",
        kind: FieldKind::LocalTime,
        required: true,
        help: "The clock time it goes live on the primary channel, on the series' clock (its time zone, not yours). For a pitch, when it would go out.",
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
        label: "Workflow (optional)",
        kind: FieldKind::Choice,
        required: false,
        help: "Empty: the default for a new video, or the one it is on now.",
    },
    Field {
        name: "brief",
        label: "Brief",
        kind: FieldKind::Markdown,
        required: false,
        help: "The pitch. Markdown.",
    },
    Field {
        name: "script",
        label: "Script",
        kind: FieldKind::Markdown,
        required: false,
        help: "Markdown.",
    },
    folders::FIELD,
];

impl ListResource for Videos {
    const PATH: &'static str = "/videos";
    const DEF: &'static ListDef = &DEF;

    fn can_view(access: &Access) -> bool {
        can_open(access, SCREEN)
    }

    fn can_insert(access: &Access) -> bool {
        can_add(access, SCREEN)
    }

    fn restrict(access: &Access, qb: &mut QueryBuilder<Postgres>) {
        viewable(access, SCREEN).restrict("v.calendar_id", qb);
    }
}

/// Where each channel stands for one video: its publication.
struct ChannelRow {
    /// The publication's page, when the person may open it.
    link: Option<Uuid>,
    channel: String,
    is_primary: bool,
    /// False when skipped or taken down.
    goes_out: bool,
    stage: String,
    go_live: String,
    upload_by: String,
}

struct AssetRow {
    pkid: Uuid,
    name: String,
    kind: String,
    stage: String,
    segment: String,
    needed: String,
    /// Not ready yet.
    waiting: bool,
}

struct ReleaseRow {
    /// Where the release is filed: a clearance need, or a talent booking.
    link: String,
    kind: String,
    label: String,
    status: &'static str,
    expires: String,
}

struct AppointmentRow {
    pkid: Uuid,
    name: String,
    when: String,
    too_late: bool,
}

struct SegmentRow {
    pkid: Uuid,
    position: i32,
    title: String,
    kind: String,
    stage: String,
    planned_seconds: String,
}

struct KitRow {
    pkid: Uuid,
    name: String,
}

struct MilestoneRow {
    pkid: Uuid,
    name: String,
    due: String,
    done: String,
}

#[derive(Template)]
#[template(path = "planning/video.html")]
struct VideoPage {
    title: String,
    path: &'static str,
    id: Uuid,
    form: FormView,
    has_diagram: bool,
    notice: Option<&'static str>,
    csrf_token: String,
    series_id: Uuid,
    series: String,
    calendar: String,
    release_clock: String,
    time_zone: String,
    release_yours: String,
    finish_yours: String,
    your_zone: String,
    stage: StageView,
    can_step: bool,
    can_archive: bool,
    channels: Vec<ChannelRow>,
    assets: Option<Vec<AssetRow>>,
    releases: Option<Vec<ReleaseRow>>,
    segments: Option<Vec<SegmentRow>>,
    milestones: Option<Vec<MilestoneRow>>,
    /// None when the person can't see the calendar's appointments.
    appointments: Option<Vec<AppointmentRow>>,
    kits: Vec<KitRow>,
    can_save_template: bool,
    /// Its folder on the NAS, with the path to copy.
    folder: Option<folders::View>,
    /// Its Kdenlive project, with the path to copy.
    project: Option<folders::View>,
    /// Why the last sync couldn't read the project.
    project_problem: Option<String>,
    /// Files the project uses from outside the file root.
    outside_files: Vec<String>,
    /// May press "Sync from Kdenlive" (Assets insert).
    can_sync: bool,
}

impl Resource for Videos {
    const NOUN: &'static str = "video";
    const FIELDS: &'static [Field] = &FIELDS;

    fn need(permission: Permission, scope: Scope) -> Need {
        Need::Screen(SCREEN, permission, scope)
    }

    async fn scope(conn: &mut PgConnection, id: Uuid) -> Result<Option<Scope>, sqlx::Error> {
        super::video_scope(conn, Some(id)).await
    }

    /// A new video lives on its series' calendar.
    async fn insert_scope(
        conn: &mut PgConnection,
        input: &Input,
    ) -> Result<Option<Scope>, sqlx::Error> {
        let calendar = sqlx::query_scalar!(
            "SELECT s.calendar_id FROM series s
               JOIN calendars c ON c.pkid = s.calendar_id AND c.archived_at IS NULL
              WHERE s.pkid = $1 AND s.archived_at IS NULL",
            input.id("series_id")
        )
        .fetch_optional(conn)
        .await?;
        Ok(calendar.map(Scope::Calendar))
    }

    async fn choices(
        conn: &mut PgConnection,
        access: &Access,
    ) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
        let series = sqlx::query!(
            r#"SELECT s.pkid, s.calendar_id, c.name || ': ' || s.title AS "label!"
                 FROM series s JOIN calendars c ON c.pkid = s.calendar_id AND c.archived_at IS NULL
                WHERE s.archived_at IS NULL
                ORDER BY lower(c.name), lower(s.title)"#
        )
        .fetch_all(&mut *conn)
        .await?;
        let formats = sqlx::query!(
            "SELECT pkid, label FROM video_formats WHERE is_active ORDER BY sort_order"
        )
        .fetch_all(&mut *conn)
        .await?;
        Ok(HashMap::from([
            (
                "series_id",
                on(
                    &viewable(access, SCREEN),
                    series
                        .into_iter()
                        .map(|r| (r.pkid, r.calendar_id, r.label))
                        .collect(),
                ),
            ),
            (
                "format_id",
                formats
                    .into_iter()
                    .map(|f| super::choice(f.pkid, f.label))
                    .collect(),
            ),
            ("workflow_id", workflow_choices(conn, KIND).await?),
        ]))
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT working_title, series_id::text AS "series_id!",
                      coalesce(episode_number::text, '') AS "episode_number!",
                      to_char(release_local, $2) AS "release_local!",
                      format_id::text AS "format_id!", workflow_id::text AS "workflow_id!",
                      brief, script, coalesce(folder_path, '') AS "folder_path!"
                 FROM videos WHERE pkid = $1 AND archived_at IS NULL"#,
            id,
            INPUT_TIME
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.working_title.clone(),
            values: HashMap::from([
                ("series_id".into(), r.series_id),
                ("episode_number".into(), r.episode_number),
                ("working_title".into(), r.working_title),
                ("release_local".into(), r.release_local),
                ("format_id".into(), r.format_id),
                ("workflow_id".into(), r.workflow_id),
                ("brief".into(), r.brief),
                ("script".into(), r.script),
                ("folder_path".into(), r.folder_path),
            ]),
        }))
    }

    /// Starts in the first stage of the chosen workflow (or the default), on the series'
    /// calendar and primary channel, with a Draft publication on the primary and each of its
    /// followers.
    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        let folder = folders::typed(&mut *conn, input).await?;
        let at = workflow::start(&mut *conn, &KIND, input.id("workflow_id"), None)
            .await
            .map_err(database_error)?;
        let id = sqlx::query_scalar!(
            "INSERT INTO videos (calendar_id, series_id, primary_channel_id, episode_number,
                                 working_title, release_local, format_id, workflow_id, state_id,
                                 brief, script)
             SELECT s.calendar_id, s.pkid, s.primary_channel_id, $2, $3, $4, $5, $6, $7, $8, $9
               FROM series s WHERE s.pkid = $1
             RETURNING pkid",
            input.id("series_id"),
            input.int("episode_number"),
            input.text("working_title"),
            input.local_time("release_local"),
            input.id("format_id"),
            at.workflow_id,
            at.state_id,
            input.text("brief"),
            input.text("script"),
        )
        .fetch_one(&mut *conn)
        .await?;
        folders::save(&mut *conn, Owner::Video, id, folder).await?;
        publications::add_drafts(conn, &[id]).await?;
        Ok(id)
    }

    /// The calendar never changes here, so the database refuses a series on another calendar.
    /// A new workflow version keeps the video's stage (the trigger checks it). A move to a
    /// series on another primary channel swaps its Draft and Skipped publications for Drafts in
    /// the new group; one already uploaded or live keeps the move refused.
    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        let folder = folders::typed(&mut *conn, input).await?;
        let new_primary = sqlx::query_scalar!(
            "SELECT primary_channel_id FROM series WHERE pkid = $1",
            input.id("series_id")
        )
        .fetch_optional(&mut *conn)
        .await?;
        publications::clear_for_move(&mut *conn, &[id], new_primary).await?;
        sqlx::query!(
            "UPDATE videos v
                SET series_id = s.pkid, primary_channel_id = s.primary_channel_id,
                    episode_number = $3, working_title = $4, release_local = $5, format_id = $6,
                    workflow_id = coalesce($7, v.workflow_id), brief = $8, script = $9
               FROM series s
              WHERE v.pkid = $1 AND v.archived_at IS NULL AND s.pkid = $2",
            id,
            input.id("series_id"),
            input.int("episode_number"),
            input.text("working_title"),
            input.local_time("release_local"),
            input.id("format_id"),
            input.id("workflow_id"),
            input.text("brief"),
            input.text("script"),
        )
        .execute(&mut *conn)
        .await?;
        folders::save(&mut *conn, Owner::Video, id, folder).await?;
        publications::add_drafts(conn, &[id]).await?;
        Ok(())
    }

    async fn archive(conn: &mut PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
        let done = sqlx::query!(
            "UPDATE videos SET archived_at = now() WHERE pkid = $1 AND archived_at IS NULL",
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
        let row = sqlx::query!(
            "SELECT brief, script FROM videos WHERE pkid = $1 AND archived_at IS NULL FOR UPDATE",
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.and_then(|r| match field {
            "brief" => Some(r.brief),
            "script" => Some(r.script),
            _ => None,
        }))
    }

    async fn set_text(
        conn: &mut PgConnection,
        id: Uuid,
        field: &str,
        text: &str,
    ) -> Result<(), sqlx::Error> {
        match field {
            "brief" => {
                sqlx::query!("UPDATE videos SET brief = $2 WHERE pkid = $1", id, text)
                    .execute(conn)
                    .await?;
            }
            "script" => {
                sqlx::query!("UPDATE videos SET script = $2 WHERE pkid = $1", id, text)
                    .execute(conn)
                    .await?;
            }
            _ => {}
        }
        Ok(())
    }

    async fn page(ctx: PageContext<'_>) -> Result<Response, AppError> {
        let mut conn = ctx.pool.acquire().await?;
        let zone = ctx.signed_in.user.time_zone.as_str();
        let v = sqlx::query!(
            r#"SELECT v.series_id AS "series_id!", s.title AS series, c.name AS calendar,
                      v.calendar_id AS "calendar_id!", v.workflow_id AS "workflow_id!",
                      v.state_id AS "state_id!", tz.code AS time_zone,
                      to_char(v.release_local, $3) AS "release_clock!",
                      to_char(v.release_at AT TIME ZONE $2, $3) AS "release_yours!",
                      to_char(v.finish_at AT TIME ZONE $2, $3) AS "finish_yours!",
                      (SELECT folder_path FROM videos WHERE pkid = $1) AS folder_path,
                      (SELECT project_path FROM videos WHERE pkid = $1) AS project_path,
                      (SELECT project_problem FROM videos WHERE pkid = $1) AS project_problem
                 FROM planned_videos v
                 JOIN series s ON s.pkid = v.series_id
                 JOIN calendars c ON c.pkid = v.calendar_id
                 JOIN time_zones tz ON tz.pkid = s.time_zone_id
                WHERE v.pkid = $1"#,
            ctx.id,
            zone,
            SHOW_TIME
        )
        .fetch_one(&mut *conn)
        .await?;
        let access = &ctx.signed_in.access;
        let scope = Scope::Calendar(v.calendar_id);
        let publishing = access.reach(Screen::Publications, Permission::View);
        let channels = sqlx::query!(
            r#"SELECT t.publication_id AS "publication_id!", t.channel_id AS "channel_id!",
                      t.channel AS "channel!", t.is_primary AS "is_primary!",
                      t.goes_out AS "goes_out!", coalesce(u.label, ws.label) AS "stage!",
                      to_char(t.go_live_at AT TIME ZONE $2, $3) AS "go_live!",
                      to_char(t.upload_by AT TIME ZONE $2, $3) AS "upload_by!"
                 FROM publication_times t
                 JOIN publications p ON p.pkid = t.publication_id
                 JOIN workflow_state_usage u ON u.workflow_id = p.workflow_id AND u.state_id = p.state_id
                 JOIN workflow_states ws ON ws.pkid = p.state_id
                WHERE t.video_id = $1
                ORDER BY t.is_primary DESC, t.go_live_at, lower(t.channel)"#,
            ctx.id,
            zone,
            SHOW_TIME
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|r| ChannelRow {
            link: publishing
                .covers(v.calendar_id, r.channel_id)
                .then_some(r.publication_id),
            channel: r.channel,
            is_primary: r.is_primary,
            goes_out: r.goes_out,
            stage: r.stage,
            go_live: r.go_live,
            upload_by: r.upload_by,
        })
        .collect();
        let assets = if access.allows(Screen::Assets, Permission::View, scope) {
            Some(
                sqlx::query!(
                    r#"SELECT a.pkid, a.name, k.label AS kind, coalesce(su.label, ws.label) AS "stage!",
                              string_agg(coalesce(g.title, 'Whole video'), ', ' ORDER BY g.position NULLS FIRST) AS "segment!",
                              to_char(min(u.needed_at) AT TIME ZONE $2, $3) AS "needed!",
                              ws.code NOT IN ('ready', 'approved', 'not_needed') AS "waiting!"
                         FROM asset_uses u
                         JOIN assets a ON a.pkid = u.asset_id
                         JOIN asset_kinds k ON k.pkid = a.kind_id
                         JOIN workflow_state_usage su ON su.workflow_id = a.workflow_id AND su.state_id = a.state_id
                         JOIN workflow_states ws ON ws.pkid = a.state_id
                         LEFT JOIN segments g ON g.pkid = u.segment_id
                        WHERE u.video_id = $1
                        GROUP BY a.pkid, a.name, k.label, su.label, ws.label, ws.code
                        ORDER BY min(u.needed_at), lower(a.name)"#,
                    ctx.id,
                    zone,
                    SHOW_TIME
                )
                .fetch_all(&mut *conn)
                .await?
                .into_iter()
                .map(|r| AssetRow {
                    pkid: r.pkid,
                    name: r.name,
                    kind: r.kind,
                    stage: r.stage,
                    segment: r.segment,
                    needed: r.needed,
                    waiting: r.waiting,
                })
                .collect(),
            )
        } else {
            None
        };
        let releases = if access.allows(Screen::Releases, Permission::View, scope) {
            Some(
                sqlx::query!(
                    r#"SELECT r.need_id AS "need_id!", r.kind AS "code!", r.kind_label AS "kind!",
                              r.label AS "label!",
                              r.status AS "status!",
                              coalesce(to_char(r.expires_at AT TIME ZONE $2, $3), '') AS "expires!"
                         FROM video_releases r
                        WHERE r.video_id = $1
                        ORDER BY r.status IN ('missing', 'expired') DESC, lower(r.label)"#,
                    ctx.id,
                    zone,
                    SHOW_TIME
                )
                .fetch_all(&mut *conn)
                .await?
                .into_iter()
                .map(|r| ReleaseRow {
                    link: match r.code.as_str() {
                        "talent" => format!("/talent/{}", r.need_id),
                        "location" => format!("/locations/{}", r.need_id),
                        _ => format!("/clearance-needs/{}", r.need_id),
                    },
                    kind: r.kind,
                    label: r.label,
                    status: match r.status.as_str() {
                        "ok" => "In hand",
                        "expired" => "Expired",
                        "not_needed" => "Not needed",
                        _ => "Missing",
                    },
                    expires: r.expires,
                })
                .collect(),
            )
        } else {
            None
        };
        let segments = if access.allows(Screen::Segments, Permission::View, scope) {
            Some(
                sqlx::query!(
                    r#"SELECT g.pkid, g.position, g.title, k.label AS kind,
                              coalesce(u.label, ws.label) AS "stage!",
                              coalesce(g.planned_seconds::text, '') AS "planned_seconds!"
                         FROM segments g
                         JOIN segment_kinds k ON k.pkid = g.kind_id
                         JOIN workflow_state_usage u ON u.workflow_id = g.workflow_id AND u.state_id = g.state_id
                         JOIN workflow_states ws ON ws.pkid = g.state_id
                        WHERE g.video_id = $1 AND g.archived_at IS NULL
                        ORDER BY g.position"#,
                    ctx.id
                )
                .fetch_all(&mut *conn)
                .await?
                .into_iter()
                .map(|r| SegmentRow {
                    pkid: r.pkid,
                    position: r.position,
                    title: r.title,
                    kind: r.kind,
                    stage: r.stage,
                    planned_seconds: r.planned_seconds,
                })
                .collect(),
            )
        } else {
            None
        };
        let milestones = if access.allows(Screen::Milestones, Permission::View, scope) {
            Some(
                sqlx::query!(
                    r#"SELECT m.pkid, m.name,
                              to_char(local_to_utc(v.finish_local - m.before_finish, v.zone)
                                      AT TIME ZONE $2, $3) AS "due!",
                              coalesce(to_char(m.done_at AT TIME ZONE $2, $3), '') AS "done!"
                         FROM milestones m JOIN planned_videos v ON v.pkid = m.video_id
                        WHERE m.video_id = $1 AND m.archived_at IS NULL
                        ORDER BY m.before_finish DESC, lower(m.name)"#,
                    ctx.id,
                    zone,
                    SHOW_TIME
                )
                .fetch_all(&mut *conn)
                .await?
                .into_iter()
                .map(|r| MilestoneRow {
                    pkid: r.pkid,
                    name: r.name,
                    due: r.due,
                    done: r.done,
                })
                .collect(),
            )
        } else {
            None
        };
        let appointments = if access.allows(Screen::Appointments, Permission::View, scope) {
            Some(
                sqlx::query!(
                    r#"SELECT a.pkid, a.name,
                              to_char(a.starts_at AT TIME ZONE $2, $3) || ' to '
                                || to_char(a.ends_at AT TIME ZONE $2, $3) AS "when!",
                              a.ends_at > local_to_utc(v.finish_local - a.needed_before, v.zone)
                                AS "too_late!"
                         FROM appointments a JOIN planned_videos v ON v.pkid = a.video_id
                        WHERE a.video_id = $1 AND a.archived_at IS NULL
                        ORDER BY a.starts_at"#,
                    ctx.id,
                    zone,
                    SHOW_TIME
                )
                .fetch_all(&mut *conn)
                .await?
                .into_iter()
                .map(|r| AppointmentRow {
                    pkid: r.pkid,
                    name: r.name,
                    when: r.when,
                    too_late: r.too_late,
                })
                .collect(),
            )
        } else {
            None
        };
        let kits = sqlx::query!(
            "SELECT x.pkid, p.name FROM video_kits x
               JOIN package_templates p ON p.pkid = x.package_template_id
              WHERE x.video_id = $1 AND x.archived_at IS NULL AND p.archived_at IS NULL
              ORDER BY lower(p.name)",
            ctx.id
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|r| KitRow {
            pkid: r.pkid,
            name: r.name,
        })
        .collect();
        let stage = steps::stage_view(
            &mut conn,
            &workflow::At {
                workflow_id: v.workflow_id,
                state_id: v.state_id,
            },
        )
        .await?;
        let folder = folders::view(&mut conn, v.folder_path).await?;
        let project = folders::view(&mut conn, v.project_path).await?;
        let outside_files = sqlx::query_scalar!(
            "SELECT path FROM project_outside_files
              WHERE video_id = $1 AND archived_at IS NULL ORDER BY path",
            ctx.id
        )
        .fetch_all(&mut *conn)
        .await?;
        render(VideoPage {
            title: ctx.record.title,
            path: Self::PATH,
            id: ctx.id,
            has_diagram: ctx.form.has_diagram(),
            form: ctx.form,
            notice: ctx.notice,
            csrf_token: ctx.csrf_token.to_string(),
            series_id: v.series_id,
            series: v.series,
            calendar: v.calendar,
            release_clock: v.release_clock,
            time_zone: v.time_zone,
            release_yours: v.release_yours,
            finish_yours: v.finish_yours,
            your_zone: zone.to_string(),
            stage,
            can_step: access.allows(SCREEN, Permission::Modify, scope),
            can_archive: access.allows(SCREEN, Permission::Delete, scope),
            channels,
            assets,
            releases,
            segments,
            milestones,
            appointments,
            kits,
            can_save_template: access.allows(Screen::Templates, Permission::Insert, scope),
            folder,
            project,
            project_problem: v.project_problem,
            outside_files,
            can_sync: access.allows(Screen::Assets, Permission::Insert, scope),
        })
    }
}

pub fn explain(constraint: &str) -> Option<&'static str> {
    Some(match constraint {
        "videos_episode_unique" => "That series already has a video with that episode number.",
        c if folders::is_folder_constraint(c) => folders::REFUSED,
        "videos_episode_number_ok" => "Episode numbers start at 1.",
        "videos_series_on_calendar" => "A video can only move to a series on its own calendar.",
        "publications_in_video_group" => {
            "This video is already uploaded or live on one of its channels, so it can't move to a series on another primary channel."
        }
        _ => return None,
    })
}

/// Moves a video one step along its workflow.
async fn step(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    Form(form): Form<StepForm>,
) -> Result<Response, AppError> {
    let scope = crud::stored_scope::<Videos>(&state.pool, id).await?;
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
        "SELECT workflow_id, state_id FROM videos WHERE pkid = $1 AND archived_at IS NULL FOR UPDATE",
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;
    match workflow::check_step(&mut tx, &at, form.to_state_id).await {
        Ok(()) => {}
        Err(workflow::Error::Refused(message)) => {
            drop(tx);
            return crud::record_page::<Videos>(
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
            "UPDATE videos SET state_id = $2 WHERE pkid = $1",
            id,
            form.to_state_id
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await
    }
    .await;
    crud::after_action::<Videos>(
        &state.pool,
        &signed_in,
        &form.csrf_token,
        id,
        result,
        explain,
    )
    .await
}
