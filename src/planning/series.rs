//! Series: every video belongs to one. A series releases on one primary channel, whose time zone
//! its release times are clock times in; that channel's followers get every episode after their
//! delays. The series' calendar is its channel's.

use std::collections::HashMap;

use askama::Template;
use axum::response::Response;
use sqlx::{PgConnection, Postgres, QueryBuilder};
use uuid::Uuid;

use super::{can_add, can_open, on, viewable};
use crate::{
    access::{Access, Permission, Scope, Screen},
    admin::SHOW_TIME,
    crud::{
        form::{Choice, Field, FieldKind, FormView, Input},
        list::{Column, Kind, ListDef},
        write::{self, Need},
        ListResource, PageContext, Record, Resource,
    },
    error::{render, AppError},
    library::wizard::{cadence_view, slot_template_choices, CadenceView},
};

pub struct Series;

const SCREEN: Screen = Screen::Series;

static COLUMNS: [Column; 6] = [
    Column {
        key: "calendar",
        label: "Calendar",
        sql: "c.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "title",
        label: "Title",
        sql: "s.title",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "channel",
        label: "Primary channel",
        sql: "ch.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "time_zone",
        label: "Release time zone",
        sql: "tz.code",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "videos",
        label: "Videos",
        sql: "(SELECT count(*) FROM videos v WHERE v.series_id = s.pkid AND v.archived_at IS NULL)",
        kind: Kind::Int,
        shown: true,
    },
    Column {
        key: "description",
        label: "Description",
        sql: "s.description",
        kind: Kind::Text,
        shown: false,
    },
];

static DEF: ListDef = ListDef {
    code: "series",
    title: "Series",
    from: "series s
           JOIN calendars c ON c.pkid = s.calendar_id
           JOIN channels ch ON ch.pkid = s.primary_channel_id
           JOIN time_zones tz ON tz.pkid = ch.time_zone_id",
    id: "s.pkid",
    live: Some("s.archived_at IS NULL AND c.archived_at IS NULL"),
    columns: &COLUMNS,
    sort: &[("calendar", false), ("title", false)],
};

static FIELDS: [Field; 3] = [
    Field {
        name: "primary_channel_id",
        label: "Primary channel",
        kind: FieldKind::Choice,
        required: true,
        help: "Episodes release here, at clock times in its time zone; its followers get them after their delays. Changing it keeps each episode's clock time, now in the new channel's zone.",
    },
    Field {
        name: "title",
        label: "Title",
        kind: FieldKind::Text(200),
        required: true,
        help: "",
    },
    Field {
        name: "description",
        label: "Description",
        kind: FieldKind::Markdown,
        required: false,
        help: "Markdown.",
    },
];

impl ListResource for Series {
    const PATH: &'static str = "/series";
    const DEF: &'static ListDef = &DEF;

    fn can_view(access: &Access) -> bool {
        can_open(access, SCREEN)
    }

    fn can_insert(access: &Access) -> bool {
        can_add(access, SCREEN)
    }

    fn restrict(access: &Access, qb: &mut QueryBuilder<Postgres>) {
        viewable(access, SCREEN).restrict("s.calendar_id", qb);
    }
}

struct EpisodeRow {
    pkid: Uuid,
    episode: String,
    working_title: String,
    release: String,
    stage: String,
}

#[derive(Template)]
#[template(path = "planning/series.html")]
struct SeriesPage {
    title: String,
    path: &'static str,
    id: Uuid,
    form: FormView,
    has_diagram: bool,
    notice: Option<&'static str>,
    csrf_token: String,
    can_archive: bool,
    time_zone: String,
    episodes: Vec<EpisodeRow>,
    can_see_videos: bool,
    cadence: Option<CadenceView>,
    can_set_cadence: bool,
    /// The video templates new slots can start from, when the person may add them.
    slot_templates: Option<Vec<Choice>>,
}

impl Resource for Series {
    const NOUN: &'static str = "series";
    const FIELDS: &'static [Field] = &FIELDS;

    fn need(permission: Permission, scope: Scope) -> Need {
        Need::Screen(SCREEN, permission, scope)
    }

    async fn scope(conn: &mut PgConnection, id: Uuid) -> Result<Option<Scope>, sqlx::Error> {
        let calendar = sqlx::query_scalar!(
            "SELECT s.calendar_id FROM series s
               JOIN calendars c ON c.pkid = s.calendar_id AND c.archived_at IS NULL
              WHERE s.pkid = $1 AND s.archived_at IS NULL",
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(calendar.map(Scope::Calendar))
    }

    /// A new series lives on its primary channel's calendar.
    async fn insert_scope(
        conn: &mut PgConnection,
        input: &Input,
    ) -> Result<Option<Scope>, sqlx::Error> {
        let calendar = sqlx::query_scalar!(
            "SELECT ch.calendar_id FROM channels ch
               JOIN calendars c ON c.pkid = ch.calendar_id AND c.archived_at IS NULL
              WHERE ch.pkid = $1 AND ch.archived_at IS NULL",
            input.id("primary_channel_id")
        )
        .fetch_optional(conn)
        .await?;
        Ok(calendar.map(Scope::Calendar))
    }

    async fn choices(
        conn: &mut PgConnection,
        access: &Access,
    ) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
        let rows = sqlx::query!(
            r#"SELECT ch.pkid, ch.calendar_id, c.name || ': ' || ch.name || ' (' || tz.code || ')' AS "label!"
                 FROM channels ch
                 JOIN calendars c ON c.pkid = ch.calendar_id AND c.archived_at IS NULL
                 JOIN time_zones tz ON tz.pkid = ch.time_zone_id
                WHERE ch.is_primary AND ch.archived_at IS NULL
                ORDER BY lower(c.name), lower(ch.name)"#
        )
        .fetch_all(conn)
        .await?;
        Ok(HashMap::from([(
            "primary_channel_id",
            on(
                &viewable(access, SCREEN),
                rows.into_iter()
                    .map(|r| (r.pkid, r.calendar_id, r.label))
                    .collect(),
            ),
        )]))
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT title, description, primary_channel_id::text AS "primary_channel_id!"
                 FROM series WHERE pkid = $1 AND archived_at IS NULL"#,
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.title.clone(),
            values: HashMap::from([
                ("title".into(), r.title),
                ("description".into(), r.description),
                ("primary_channel_id".into(), r.primary_channel_id),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar!(
            "INSERT INTO series (calendar_id, primary_channel_id, title, description)
             SELECT ch.calendar_id, ch.pkid, $2, $3 FROM channels ch WHERE ch.pkid = $1
             RETURNING pkid",
            input.id("primary_channel_id"),
            input.text("title"),
            input.text("description"),
        )
        .fetch_one(conn)
        .await
    }

    /// The calendar never changes here, so the database refuses a channel on another one.
    /// The episodes' copy of the primary channel follows (ON UPDATE CASCADE).
    /// Moving a series to another primary channel carries its videos: their Draft and Skipped
    /// publications give way to Drafts in the new group. A video already uploaded or live on
    /// one of its channels keeps the move refused.
    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        let videos = sqlx::query_scalar!("SELECT pkid FROM videos WHERE series_id = $1", id)
            .fetch_all(&mut *conn)
            .await?;
        super::publications::clear_for_move(&mut *conn, &videos, input.id("primary_channel_id"))
            .await?;
        sqlx::query!(
            "UPDATE series SET primary_channel_id = $2, title = $3, description = $4
              WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.id("primary_channel_id"),
            input.text("title"),
            input.text("description"),
        )
        .execute(&mut *conn)
        .await?;
        super::publications::add_drafts(conn, &videos).await?;
        Ok(())
    }

    async fn archive(conn: &mut PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
        let done = sqlx::query!(
            "UPDATE series SET archived_at = now() WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .execute(conn)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    fn explain(constraint: &str) -> Option<&'static str> {
        Some(match constraint {
            "series_title_unique" => "That calendar already has a series with that title.",
            "series_on_a_primary" => {
                "A series releases on a primary channel of its own calendar, not a follower."
            }
            "publications_in_video_group" => {
                "A video in this series is already uploaded or live on one of its channels, so the series can't move to another primary channel."
            }
            _ => return None,
        })
    }

    async fn text(
        conn: &mut PgConnection,
        id: Uuid,
        field: &str,
    ) -> Result<Option<String>, sqlx::Error> {
        if field != "description" {
            return Ok(None);
        }
        sqlx::query_scalar!(
            "SELECT description FROM series WHERE pkid = $1 AND archived_at IS NULL FOR UPDATE",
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
        if field == "description" {
            sqlx::query!(
                "UPDATE series SET description = $2 WHERE pkid = $1",
                id,
                text
            )
            .execute(conn)
            .await?;
        }
        Ok(())
    }

    /// The form, then the episodes in release order.
    async fn page(ctx: PageContext<'_>) -> Result<Response, AppError> {
        let mut conn = ctx.pool.acquire().await?;
        let scope = ctx.scope;
        let access = &ctx.signed_in.access;
        let can_see_videos = write::allowed(
            access,
            Need::Screen(Screen::Videos, Permission::View, scope),
        );
        let time_zone = sqlx::query_scalar!(
            "SELECT tz.code FROM series s
               JOIN channels ch ON ch.pkid = s.primary_channel_id
               JOIN time_zones tz ON tz.pkid = ch.time_zone_id
              WHERE s.pkid = $1",
            ctx.id
        )
        .fetch_one(&mut *conn)
        .await?;
        let episodes = if can_see_videos {
            sqlx::query!(
                r#"SELECT v.pkid, coalesce(v.episode_number::text, '') AS "episode!", v.working_title,
                          to_char(v.release_local, $2) AS "release!",
                          coalesce(u.label, ws.label) AS "stage!"
                     FROM videos v
                     JOIN workflow_state_usage u ON u.workflow_id = v.workflow_id AND u.state_id = v.state_id
                     JOIN workflow_states ws ON ws.pkid = v.state_id
                    WHERE v.series_id = $1 AND v.archived_at IS NULL
                    ORDER BY v.release_local, v.episode_number"#,
                ctx.id,
                SHOW_TIME
            )
            .fetch_all(&mut *conn)
            .await?
            .into_iter()
            .map(|r| EpisodeRow {
                pkid: r.pkid,
                episode: r.episode,
                working_title: r.working_title,
                release: r.release,
                stage: r.stage,
            })
            .collect()
        } else {
            Vec::new()
        };
        let cadence = cadence_view(&mut conn, ctx.id).await?;
        let slot_templates = match scope {
            Scope::Calendar(calendar_id)
                if access.allows(Screen::Videos, Permission::Insert, scope)
                    && access.allows(Screen::Templates, Permission::View, scope) =>
            {
                Some(slot_template_choices(&mut conn, calendar_id).await?)
            }
            _ => None,
        };
        render(SeriesPage {
            title: ctx.record.title,
            path: Self::PATH,
            id: ctx.id,
            has_diagram: ctx.form.has_diagram(),
            form: ctx.form,
            notice: ctx.notice,
            csrf_token: ctx.csrf_token.to_string(),
            can_archive: access.allows(SCREEN, Permission::Delete, scope),
            time_zone,
            episodes,
            can_see_videos,
            cadence,
            can_set_cadence: access.allows(SCREEN, Permission::Modify, scope),
            slot_templates,
        })
    }
}
