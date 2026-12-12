//! Series: every video belongs to one. A series releases on one primary channel, and that
//! channel's followers get every episode after their delays. The series owns the clock: its
//! time zone is the one its releases, delays, upload leads, deadlines and cadences count on.
//! It runs from a start to an optional end; how many episodes that is comes from its cadences
//! ([`crate::library::wizard`]) and is worked out, never stored. The series' calendar is its
//! channel's.

use std::collections::HashMap;

use askama::Template;
use axum::response::Response;
use sqlx::{PgConnection, Postgres, QueryBuilder};
use uuid::Uuid;

use super::{can_add, can_open, on, viewable};
use crate::{
    access::{Access, Permission, Scope, Screen},
    admin::{INPUT_TIME, SHOW_TIME},
    auth::SignedIn,
    crud::{
        form::{Choice, Field, FieldKind, FormView, Input},
        list::{Column, Kind, ListDef},
        write::{self, Need},
        ListResource, PageContext, Record, Resource,
    },
    error::{render, AppError},
    folders::{self, Owner},
    library::wizard::{cadence_rows, slot_template_choices, CadenceRow},
};

pub struct Series;

const SCREEN: Screen = Screen::Series;

static COLUMNS: [Column; 9] = [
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
        label: "Time zone",
        sql: "tz.code",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "starts_at",
        label: "Starts",
        sql: "s.starts_at",
        kind: Kind::Time,
        shown: true,
    },
    Column {
        key: "ends_at",
        label: "Ends",
        sql: "s.ends_at",
        kind: Kind::Time,
        shown: true,
    },
    Column {
        key: "planned",
        label: "Planned episodes",
        sql: "series_planned_count(s.pkid)",
        kind: Kind::Int,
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
           JOIN time_zones tz ON tz.pkid = s.time_zone_id",
    id: "s.pkid",
    live: Some("s.archived_at IS NULL AND c.archived_at IS NULL"),
    columns: &COLUMNS,
    sort: &[("calendar", false), ("title", false)],
};

static FIELDS: [Field; 7] = [
    Field {
        name: "primary_channel_id",
        label: "Primary channel",
        kind: FieldKind::Choice,
        required: true,
        help: "Episodes release here; its followers get them after their delays.",
    },
    Field {
        name: "title",
        label: "Title",
        kind: FieldKind::Text(200),
        required: true,
        help: "",
    },
    Field {
        name: "time_zone_id",
        label: "Time zone",
        kind: FieldKind::Choice,
        required: true,
        help: "The series' clock: releases, follower delays, upload leads, deadlines and cadences all count on it. Changing it keeps each episode's clock time, now in the new zone.",
    },
    Field {
        name: "starts_at",
        label: "Starts",
        kind: FieldKind::LocalTime,
        required: true,
        help: "On the series' clock. Cadences such as every other week count from here.",
    },
    Field {
        name: "ends_at",
        label: "Ends (optional)",
        kind: FieldKind::LocalTime,
        required: false,
        help: "On the series' clock. With an end, the page shows how many episodes the cadences plan.",
    },
    Field {
        name: "description",
        label: "Description",
        kind: FieldKind::Markdown,
        required: false,
        help: "Markdown.",
    },
    folders::FIELD,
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
    /// The episodes of the same format just before and after it, whose slots it can trade
    /// with; None at either end, or when either is already out.
    earlier: Option<Uuid>,
    later: Option<Uuid>,
    /// Released or published already, so it stays in its slot.
    out: bool,
    /// Its folder's name, when that names another episode number (it moved slots after its
    /// folder was in use, and the app never renames a real folder).
    stale_folder: Option<String>,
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
    /// Episodes the cadences plan from the start to the end; None with no end.
    planned: Option<i64>,
    cadences: Vec<CadenceRow>,
    can_set_cadence: bool,
    can_add_slots: bool,
    /// Videos modify: may move episodes between slots.
    can_move: bool,
    /// The video templates on the series' calendar, when the person may see them.
    slot_templates: Option<Vec<Choice>>,
    /// Its folder on the NAS, with the path to copy.
    folder: Option<folders::View>,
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
            r#"SELECT ch.pkid, ch.calendar_id, c.name || ': ' || ch.name AS "label!"
                 FROM channels ch
                 JOIN calendars c ON c.pkid = ch.calendar_id AND c.archived_at IS NULL
                WHERE ch.is_primary AND ch.archived_at IS NULL
                ORDER BY lower(c.name), lower(ch.name)"#
        )
        .fetch_all(&mut *conn)
        .await?;
        Ok(HashMap::from([
            (
                "primary_channel_id",
                on(
                    &viewable(access, SCREEN),
                    rows.into_iter()
                        .map(|r| (r.pkid, r.calendar_id, r.label))
                        .collect(),
                ),
            ),
            ("time_zone_id", zone_choices(conn).await?),
        ]))
    }

    async fn new_values(
        conn: &mut PgConnection,
        signed_in: &SignedIn,
    ) -> Result<HashMap<String, String>, sqlx::Error> {
        new_series_values(conn, &signed_in.user.time_zone).await
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT s.title, s.description, s.primary_channel_id::text AS "primary_channel_id!",
                      s.time_zone_id::text AS "time_zone_id!",
                      to_char(s.starts_at AT TIME ZONE tz.code, $2) AS "starts_at!",
                      coalesce(to_char(s.ends_at AT TIME ZONE tz.code, $2), '') AS "ends_at!",
                      coalesce(s.folder_path, '') AS "folder_path!"
                 FROM series s JOIN time_zones tz ON tz.pkid = s.time_zone_id
                WHERE s.pkid = $1 AND s.archived_at IS NULL"#,
            id,
            INPUT_TIME
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.title.clone(),
            values: HashMap::from([
                ("title".into(), r.title),
                ("description".into(), r.description),
                ("primary_channel_id".into(), r.primary_channel_id),
                ("time_zone_id".into(), r.time_zone_id),
                ("starts_at".into(), r.starts_at),
                ("ends_at".into(), r.ends_at),
                ("folder_path".into(), r.folder_path),
            ]),
        }))
    }

    /// The start and end are typed on the series' own clock.
    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        let folder = folders::typed(&mut *conn, input).await?;
        let id = insert_series(
            &mut *conn,
            input.id("primary_channel_id"),
            &input.text("title"),
            &input.text("description"),
            input.id("time_zone_id"),
            input.local_time("starts_at"),
            input.local_time("ends_at"),
        )
        .await?;
        if folder.is_some() {
            folders::save(conn, Owner::Series, id, folder).await?;
        }
        Ok(id)
    }

    /// The calendar never changes here, so the database refuses a channel on another one.
    /// The episodes' copy of the primary channel follows (ON UPDATE CASCADE).
    /// Moving a series to another primary channel carries its videos: their Draft and Skipped
    /// publications give way to Drafts in the new group. A video already uploaded or live on
    /// one of its channels keeps the move refused.
    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        let folder = folders::typed(&mut *conn, input).await?;
        let videos = sqlx::query_scalar!("SELECT pkid FROM videos WHERE series_id = $1", id)
            .fetch_all(&mut *conn)
            .await?;
        super::publications::clear_for_move(&mut *conn, &videos, input.id("primary_channel_id"))
            .await?;
        sqlx::query!(
            "UPDATE series s
                SET primary_channel_id = $2, title = $3, description = $4, time_zone_id = tz.pkid,
                    starts_at = local_to_utc($6, tz.code), ends_at = local_to_utc($7, tz.code)
               FROM time_zones tz
              WHERE s.pkid = $1 AND s.archived_at IS NULL AND tz.pkid = $5",
            id,
            input.id("primary_channel_id"),
            input.text("title"),
            input.text("description"),
            input.id("time_zone_id"),
            input.local_time("starts_at"),
            input.local_time("ends_at"),
        )
        .execute(&mut *conn)
        .await?;
        folders::save(&mut *conn, Owner::Series, id, folder).await?;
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
            "series_dates_ok" => "A series ends after it starts.",
            c if folders::is_folder_constraint(c) => folders::REFUSED,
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
        let head = sqlx::query!(
            r#"SELECT tz.code AS time_zone, series_planned_count(s.pkid) AS planned, s.folder_path
                 FROM series s JOIN time_zones tz ON tz.pkid = s.time_zone_id
                WHERE s.pkid = $1"#,
            ctx.id
        )
        .fetch_one(&mut *conn)
        .await?;
        let time_zone = head.time_zone;
        let episodes = if can_see_videos {
            sqlx::query!(
                r#"SELECT e.pkid, e.episode AS "episode!", e.working_title, e.release AS "release!",
                          e.stage AS "stage!", e.out AS "out!",
                          CASE WHEN e.folder_number IS DISTINCT FROM e.episode_number
                                AND e.folder_number IS NOT NULL
                               THEN e.folder_name END AS stale_folder,
                          CASE WHEN NOT e.out AND NOT e.earlier_out THEN e.earlier END AS earlier,
                          CASE WHEN NOT e.out AND NOT e.later_out THEN e.later END AS later
                     FROM (SELECT x.*,
                                  lag(x.pkid) OVER w AS earlier,
                                  coalesce(lag(x.out) OVER w, TRUE) AS earlier_out,
                                  lead(x.pkid) OVER w AS later,
                                  coalesce(lead(x.out) OVER w, TRUE) AS later_out
                             FROM (SELECT v.pkid, v.format_id, v.release_local, v.episode_number,
                                          coalesce(v.episode_number::text, '') AS episode,
                                          v.working_title, to_char(v.release_local, $2) AS release,
                                          f.folder_name, f.folder_number,
                                          coalesce(u.label, ws.label) AS stage,
                                          (local_to_utc(v.release_local, tz.code) <= now()
                                           OR EXISTS (SELECT 1 FROM publications p
                                                       WHERE p.video_id = v.pkid AND p.archived_at IS NULL
                                                         AND p.published_at IS NOT NULL)) AS out
                                     FROM videos v
                                     JOIN series s ON s.pkid = v.series_id
                                     JOIN time_zones tz ON tz.pkid = s.time_zone_id
                                     JOIN workflow_state_usage u ON u.workflow_id = v.workflow_id AND u.state_id = v.state_id
                                     JOIN workflow_states ws ON ws.pkid = v.state_id
                                    -- The slot its folder names: 'E012/hope' or 'E012_hope'.
                                    CROSS JOIN LATERAL (
                                         SELECT substring(v.folder_path, '([^/]+/[^/]+)$') AS folder_name,
                                                coalesce(substring(v.folder_path, '/E([0-9]+)/[^/]+$'),
                                                         substring(v.folder_path, '/E([0-9]+)_[^/]*$'))::int
                                                    AS folder_number) f
                                    WHERE v.series_id = $1 AND v.archived_at IS NULL) x
                           WINDOW w AS (PARTITION BY x.format_id
                                        ORDER BY x.release_local, x.episode_number NULLS LAST, x.pkid)) e
                    ORDER BY e.release_local, e.episode_number NULLS LAST, e.pkid"#,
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
                earlier: r.earlier,
                later: r.later,
                out: r.out,
                stale_folder: r.stale_folder,
            })
            .collect()
        } else {
            Vec::new()
        };
        let cadences = cadence_rows(&mut conn, ctx.id).await?;
        let slot_templates = match scope {
            Scope::Calendar(calendar_id)
                if access.allows(Screen::Templates, Permission::View, scope) =>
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
            planned: head.planned,
            cadences,
            can_add_slots: access.allows(Screen::Videos, Permission::Insert, scope),
            can_move: access.allows(Screen::Videos, Permission::Modify, scope),
            can_set_cadence: access.allows(SCREEN, Permission::Modify, scope),
            slot_templates,
            folder: folders::view(&mut conn, head.folder_path).await?,
        })
    }
}

/// Every time zone, for pickers.
pub async fn zone_choices(conn: &mut PgConnection) -> Result<Vec<Choice>, sqlx::Error> {
    Ok(
        sqlx::query!("SELECT pkid, code FROM time_zones WHERE is_active ORDER BY code")
            .fetch_all(conn)
            .await?
            .into_iter()
            .map(|z| super::choice(z.pkid, z.code))
            .collect(),
    )
}

/// What a new series form starts with: the viewer's time zone, starting today at midnight on
/// that clock.
pub async fn new_series_values(
    conn: &mut PgConnection,
    zone: &str,
) -> Result<HashMap<String, String>, sqlx::Error> {
    let row = sqlx::query!(
        r#"SELECT pkid::text AS "zone!",
                  to_char(date_trunc('day', now() AT TIME ZONE code), $2) AS "today!"
             FROM time_zones WHERE code = $1"#,
        zone,
        INPUT_TIME
    )
    .fetch_optional(conn)
    .await?;
    Ok(row
        .map(|r| {
            HashMap::from([
                ("time_zone_id".to_string(), r.zone),
                ("starts_at".to_string(), r.today),
            ])
        })
        .unwrap_or_default())
}

/// Adds a series on primary channel `channel_id` (its calendar is the channel's) on the clock of
/// zone `zone_id`, from the clock time `starts_local` to `ends_local` on that clock.
pub async fn insert_series(
    conn: &mut PgConnection,
    channel_id: Option<Uuid>,
    title: &str,
    description: &str,
    zone_id: Option<Uuid>,
    starts_local: Option<chrono::NaiveDateTime>,
    ends_local: Option<chrono::NaiveDateTime>,
) -> Result<Uuid, sqlx::Error> {
    let id = sqlx::query_scalar!(
        "INSERT INTO series (calendar_id, primary_channel_id, title, description, time_zone_id,
                             starts_at, ends_at)
         SELECT ch.calendar_id, ch.pkid, $2, $3, tz.pkid, local_to_utc($5, tz.code),
                local_to_utc($6, tz.code)
           FROM channels ch, time_zones tz
          WHERE ch.pkid = $1 AND tz.pkid = $4
         RETURNING pkid",
        channel_id,
        title,
        description,
        zone_id,
        starts_local,
        ends_local,
    )
    .fetch_one(&mut *conn)
    .await?;
    folders::suggest(conn, Owner::Series, id).await?;
    Ok(id)
}
