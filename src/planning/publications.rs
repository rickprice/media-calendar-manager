//! Publishing: one publication per video and channel, with its own title, description, tags
//! and visibility. A new video gets a Draft on its primary channel and every follower of it;
//! leaving a channel out is the Skip step, never a delete. Go-live times and upload deadlines
//! are worked out from the video's release (`publication_times`), and the video's finish is
//! the earliest upload deadline over the publications that go out.
//!
//! The Publishing screen is the one a channel grant opens (Q12): someone granted one channel
//! sees and works on that channel's publications only, and the video's title, but not the
//! video itself. Every check takes the calendar and channel from the stored row.

use std::collections::HashMap;

use askama::Template;
use axum::{response::Response, routing::post, Router};
use sqlx::{PgConnection, Postgres, QueryBuilder};
use uuid::Uuid;

use super::{
    choice, database_error,
    steps::{self, StageView, Stepped},
    workflow_choices,
};
use crate::{
    access::{Access, Permission, Reach, Scope, Screen},
    admin::SHOW_TIME,
    auth::SignedIn,
    crud::{
        form::{Choice, Field, FieldKind, FormView, Input},
        list::{Column, Kind, ListDef},
        write::Need,
        ListResource, PageContext, Record, Resource,
    },
    error::{render, AppError},
    AppState,
};

pub struct Publications;

pub const KIND: workflow::Kind = workflow::Kind("publication");
const SCREEN: Screen = Screen::Publications;

pub fn routes() -> Router<AppState> {
    Router::new().route(
        &format!("{}/{{id}}/step", Publications::PATH),
        post(steps::step::<Publications>),
    )
}

/// Where the person may do `permission` on publications: whole calendars and single channels.
pub fn reach(access: &Access, permission: Permission) -> Reach {
    access.reach(SCREEN, permission)
}

static COLUMNS: [Column; 13] = [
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
        key: "channel",
        label: "Channel",
        sql: "ch.name",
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
        key: "go_live_at",
        label: "Goes live",
        sql: "t.go_live_at",
        kind: Kind::Time,
        shown: true,
    },
    Column {
        key: "upload_by",
        label: "Upload by",
        sql: "t.upload_by",
        kind: Kind::Time,
        shown: true,
    },
    Column {
        key: "title",
        label: "Title",
        sql: "coalesce(p.title, v.working_title)",
        kind: Kind::Text,
        shown: false,
    },
    Column {
        key: "visibility",
        label: "Visibility",
        sql: "vis.label",
        kind: Kind::Text,
        shown: false,
    },
    Column {
        key: "is_premiere",
        label: "Premiere",
        sql: "p.is_premiere",
        kind: Kind::Bool,
        shown: false,
    },
    Column {
        key: "tags",
        label: "Tags",
        sql: "array_to_string(p.tags, ', ')",
        kind: Kind::Text,
        shown: false,
    },
    Column {
        key: "published_at",
        label: "Went live",
        sql: "p.published_at",
        kind: Kind::Time,
        shown: false,
    },
    Column {
        key: "platform_url",
        label: "Link",
        sql: "p.platform_url",
        kind: Kind::Text,
        shown: false,
    },
    Column {
        key: "skip_reason",
        label: "Why skipped",
        sql: "p.skip_reason",
        kind: Kind::Text,
        shown: false,
    },
];

static DEF: ListDef = ListDef {
    code: "publications",
    title: "Publishing",
    from: "publications p
           JOIN publication_times t ON t.publication_id = p.pkid
           JOIN videos v ON v.pkid = p.video_id
           JOIN series s ON s.pkid = v.series_id
           JOIN calendars c ON c.pkid = p.calendar_id
           JOIN channels ch ON ch.pkid = p.channel_id
           JOIN visibilities vis ON vis.pkid = p.visibility_id
           JOIN workflow_state_usage u ON u.workflow_id = p.workflow_id AND u.state_id = p.state_id
           JOIN workflow_states ws ON ws.pkid = p.state_id",
    id: "p.pkid",
    live: Some(
        "p.archived_at IS NULL AND v.archived_at IS NULL AND s.archived_at IS NULL
         AND c.archived_at IS NULL AND ch.archived_at IS NULL",
    ),
    columns: &COLUMNS,
    sort: &[("go_live_at", false), ("channel", false)],
};

static FIELDS: [Field; 10] = [
    Field {
        name: "video_id",
        label: "Video",
        kind: FieldKind::Choice,
        required: true,
        help: "Fixed once added.",
    },
    Field {
        name: "channel_id",
        label: "Channel",
        kind: FieldKind::Choice,
        required: true,
        help: "Fixed once added: the video's primary channel or one of its followers.",
    },
    Field {
        name: "visibility_id",
        label: "Visibility",
        kind: FieldKind::Choice,
        required: true,
        help: "",
    },
    Field {
        name: "is_premiere",
        label: "Premiere (plays at its go-live time with live chat)",
        kind: FieldKind::Bool,
        required: false,
        help: "",
    },
    Field {
        name: "title",
        label: "Title (optional)",
        kind: FieldKind::Text(100),
        required: false,
        help: "Empty: the video's working title.",
    },
    Field {
        name: "description",
        label: "Description",
        kind: FieldKind::Markdown,
        required: false,
        help: "Markdown.",
    },
    Field {
        name: "tags",
        label: "Tags (optional)",
        kind: FieldKind::Text(500),
        required: false,
        help: "Separated by commas.",
    },
    Field {
        name: "platform_url",
        label: "Link on the platform (optional)",
        kind: FieldKind::Text(500),
        required: false,
        help: "Once it is uploaded.",
    },
    Field {
        name: "skip_reason",
        label: "Why skipped (optional)",
        kind: FieldKind::Text(300),
        required: false,
        help: "A note for when this channel is left out.",
    },
    Field {
        name: "workflow_id",
        label: "Workflow (optional)",
        kind: FieldKind::Choice,
        required: false,
        help: "Empty: the default for a new publication, or the one it is on now.",
    },
];

impl ListResource for Publications {
    const PATH: &'static str = "/publications";
    const DEF: &'static ListDef = &DEF;

    fn can_view(access: &Access) -> bool {
        !reach(access, Permission::View).is_empty()
    }

    fn can_insert(access: &Access) -> bool {
        !reach(access, Permission::Insert).is_empty()
    }

    fn restrict(access: &Access, qb: &mut QueryBuilder<Postgres>) {
        reach(access, Permission::View).restrict("p.calendar_id", "p.channel_id", qb);
    }
}

#[derive(Template)]
#[template(path = "planning/publication.html")]
struct PublicationPage {
    title: String,
    path: &'static str,
    id: Uuid,
    form: FormView,
    has_diagram: bool,
    notice: Option<&'static str>,
    csrf_token: String,
    video_id: Uuid,
    video: String,
    can_open_video: bool,
    channel: String,
    is_primary: bool,
    go_live: String,
    upload_by: String,
    channel_clock: String,
    published: String,
    your_zone: String,
    stage: StageView,
    can_step: bool,
}

/// The calendar and channel a live publication is on (its video, series, calendar and channel
/// live too).
async fn stored_scope(conn: &mut PgConnection, id: Uuid) -> Result<Option<Scope>, sqlx::Error> {
    let row = sqlx::query!(
        "SELECT p.calendar_id, p.channel_id FROM publications p
           JOIN videos v ON v.pkid = p.video_id AND v.archived_at IS NULL
           JOIN series s ON s.pkid = v.series_id AND s.archived_at IS NULL
           JOIN calendars c ON c.pkid = p.calendar_id AND c.archived_at IS NULL
           JOIN channels ch ON ch.pkid = p.channel_id AND ch.archived_at IS NULL
          WHERE p.pkid = $1 AND p.archived_at IS NULL",
        id
    )
    .fetch_optional(conn)
    .await?;
    Ok(row.map(|r| Scope::Channel {
        calendar_id: r.calendar_id,
        channel_id: r.channel_id,
    }))
}

impl Resource for Publications {
    const NOUN: &'static str = "publication";
    const FIELDS: &'static [Field] = &FIELDS;
    /// Leaving a channel out is the Skip step; publications are never archived from here.
    const ARCHIVE: Option<&'static str> = None;

    fn need(permission: Permission, scope: Scope) -> Need {
        Need::Screen(SCREEN, permission, scope)
    }

    async fn scope(conn: &mut PgConnection, id: Uuid) -> Result<Option<Scope>, sqlx::Error> {
        stored_scope(conn, id).await
    }

    /// A new publication lives on the channel picked, on that channel's calendar.
    async fn insert_scope(
        conn: &mut PgConnection,
        input: &Input,
    ) -> Result<Option<Scope>, sqlx::Error> {
        let row = sqlx::query!(
            "SELECT ch.calendar_id, ch.pkid FROM channels ch
               JOIN calendars c ON c.pkid = ch.calendar_id AND c.archived_at IS NULL
              WHERE ch.pkid = $1 AND ch.archived_at IS NULL",
            input.id("channel_id")
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Scope::Channel {
            calendar_id: r.calendar_id,
            channel_id: r.pkid,
        }))
    }

    /// Videos and channels where the person may see publications: on calendars they reach,
    /// or in the group of a channel they reach.
    async fn choices(
        conn: &mut PgConnection,
        access: &Access,
    ) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
        let reach = reach(access, Permission::View);
        let videos = sqlx::query!(
            r#"SELECT v.pkid, v.calendar_id,
                      c.name || ': ' || s.title
                        || coalesce(' #' || v.episode_number, '') || ' ' || v.working_title AS "label!",
                      array(SELECT ch.pkid FROM channels ch
                             WHERE ch.primary_channel_id = v.primary_channel_id
                               AND ch.archived_at IS NULL) AS "channels!"
                 FROM videos v
                 JOIN series s ON s.pkid = v.series_id AND s.archived_at IS NULL
                 JOIN calendars c ON c.pkid = v.calendar_id AND c.archived_at IS NULL
                WHERE v.archived_at IS NULL
                ORDER BY lower(c.name), lower(s.title), v.release_local"#
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .filter(|v| {
            reach.calendars.contains(v.calendar_id)
                || v.channels.iter().any(|ch| reach.channels.contains(ch))
        })
        .map(|v| choice(v.pkid, v.label))
        .collect();
        let channels = sqlx::query!(
            r#"SELECT ch.pkid, ch.calendar_id,
                      c.name || ': ' || ch.name
                        || CASE WHEN ch.is_primary THEN ' (primary)'
                                ELSE ' (follows ' || pc.name || ')' END AS "label!"
                 FROM channels ch
                 JOIN channels pc ON pc.pkid = ch.primary_channel_id
                 JOIN calendars c ON c.pkid = ch.calendar_id AND c.archived_at IS NULL
                WHERE ch.archived_at IS NULL
                ORDER BY lower(c.name), lower(pc.name), NOT ch.is_primary, lower(ch.name)"#
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .filter(|ch| reach.covers(ch.calendar_id, ch.pkid))
        .map(|ch| choice(ch.pkid, ch.label))
        .collect();
        let visibilities = sqlx::query!(
            "SELECT pkid, label FROM visibilities WHERE is_active ORDER BY sort_order"
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|v| choice(v.pkid, v.label))
        .collect();
        Ok(HashMap::from([
            ("video_id", videos),
            ("channel_id", channels),
            ("visibility_id", visibilities),
            ("workflow_id", workflow_choices(conn, KIND).await?),
        ]))
    }

    async fn new_values(
        conn: &mut PgConnection,
        _signed_in: &SignedIn,
    ) -> Result<HashMap<String, String>, sqlx::Error> {
        let public = sqlx::query_scalar!(
            "SELECT pkid::text AS \"pkid!\" FROM visibilities WHERE code = 'public'"
        )
        .fetch_optional(conn)
        .await?;
        Ok(public
            .map(|p| HashMap::from([("visibility_id".to_string(), p)]))
            .unwrap_or_default())
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT v.working_title || ' on ' || ch.name AS "heading!",
                      p.video_id::text AS "video_id!", p.channel_id::text AS "channel_id!",
                      p.visibility_id::text AS "visibility_id!", p.is_premiere,
                      coalesce(p.title, '') AS "title!", p.description,
                      array_to_string(p.tags, ', ') AS "tags!",
                      coalesce(p.platform_url, '') AS "platform_url!",
                      coalesce(p.skip_reason, '') AS "skip_reason!",
                      p.workflow_id::text AS "workflow_id!"
                 FROM publications p
                 JOIN videos v ON v.pkid = p.video_id
                 JOIN channels ch ON ch.pkid = p.channel_id
                WHERE p.pkid = $1 AND p.archived_at IS NULL"#,
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.heading,
            values: HashMap::from([
                ("video_id".into(), r.video_id),
                ("channel_id".into(), r.channel_id),
                ("visibility_id".into(), r.visibility_id),
                ("is_premiere".into(), r.is_premiere.to_string()),
                ("title".into(), r.title),
                ("description".into(), r.description),
                ("tags".into(), r.tags),
                ("platform_url".into(), r.platform_url),
                ("skip_reason".into(), r.skip_reason),
                ("workflow_id".into(), r.workflow_id),
            ]),
        }))
    }

    /// Starts in Draft, in the video's group (the database refuses any other channel).
    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        let at = workflow::start(&mut *conn, &KIND, input.id("workflow_id"), None)
            .await
            .map_err(database_error)?;
        sqlx::query_scalar!(
            r#"INSERT INTO publications (calendar_id, video_id, channel_id, primary_channel_id,
                                         workflow_id, state_id, visibility_id, is_premiere, title,
                                         description, tags, platform_url, skip_reason)
               SELECT v.calendar_id, v.pkid, $2, v.primary_channel_id, $3, $4, $5, $6, $7, $8,
                      array_remove(regexp_split_to_array(btrim(coalesce($9, '')), '\s*,\s*'), ''),
                      $10, $11
                 FROM videos v WHERE v.pkid = $1
               RETURNING pkid"#,
            input.id("video_id"),
            input.id("channel_id"),
            at.workflow_id,
            at.state_id,
            input.id("visibility_id"),
            input.bool("is_premiere"),
            input.opt_text("title"),
            input.text("description"),
            input.opt_text("tags"),
            input.opt_text("platform_url"),
            input.opt_text("skip_reason"),
        )
        .fetch_one(conn)
        .await
    }

    /// The video and channel stay as they are: the access check was made on this channel.
    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            r#"UPDATE publications
                  SET visibility_id = $2, is_premiere = $3, title = $4, description = $5,
                      tags = array_remove(regexp_split_to_array(btrim(coalesce($6, '')), '\s*,\s*'), ''),
                      platform_url = $7, skip_reason = $8, workflow_id = coalesce($9, workflow_id)
                WHERE pkid = $1 AND archived_at IS NULL"#,
            id,
            input.id("visibility_id"),
            input.bool("is_premiere"),
            input.opt_text("title"),
            input.text("description"),
            input.opt_text("tags"),
            input.opt_text("platform_url"),
            input.opt_text("skip_reason"),
            input.id("workflow_id"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    fn explain(constraint: &str) -> Option<&'static str> {
        explain(constraint)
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
            "SELECT description FROM publications WHERE pkid = $1 AND archived_at IS NULL FOR UPDATE",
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
                "UPDATE publications SET description = $2 WHERE pkid = $1",
                id,
                text
            )
            .execute(conn)
            .await?;
        }
        Ok(())
    }

    async fn page(ctx: PageContext<'_>) -> Result<Response, AppError> {
        let mut conn = ctx.pool.acquire().await?;
        let zone = ctx.signed_in.user.time_zone.as_str();
        let p = sqlx::query!(
            r#"SELECT p.video_id, v.working_title, p.calendar_id, p.workflow_id, p.state_id,
                      t.channel AS "channel!", t.is_primary AS "is_primary!",
                      to_char(t.go_live_at AT TIME ZONE $2, $3) AS "go_live!",
                      to_char(t.upload_by AT TIME ZONE $2, $3) AS "upload_by!",
                      to_char(t.go_live_local, $3) || ' ' || t.zone AS "channel_clock!",
                      coalesce(to_char(p.published_at AT TIME ZONE $2, $3), '') AS "published!"
                 FROM publications p
                 JOIN publication_times t ON t.publication_id = p.pkid
                 JOIN videos v ON v.pkid = p.video_id
                WHERE p.pkid = $1"#,
            ctx.id,
            zone,
            SHOW_TIME
        )
        .fetch_one(&mut *conn)
        .await?;
        let stage = steps::stage_view(
            &mut conn,
            &workflow::At {
                workflow_id: p.workflow_id,
                state_id: p.state_id,
            },
        )
        .await?;
        let access = &ctx.signed_in.access;
        render(PublicationPage {
            title: ctx.record.title,
            path: Self::PATH,
            id: ctx.id,
            has_diagram: ctx.form.has_diagram(),
            form: ctx.form,
            notice: ctx.notice,
            csrf_token: ctx.csrf_token.to_string(),
            video_id: p.video_id,
            video: p.working_title,
            can_open_video: access.allows(
                Screen::Videos,
                Permission::View,
                Scope::Calendar(p.calendar_id),
            ),
            channel: p.channel,
            is_primary: p.is_primary,
            go_live: p.go_live,
            upload_by: p.upload_by,
            channel_clock: p.channel_clock,
            published: p.published,
            your_zone: zone.to_string(),
            stage,
            can_step: access.allows(SCREEN, Permission::Modify, ctx.scope),
        })
    }
}

impl Stepped for Publications {
    async fn lock(conn: &mut PgConnection, id: Uuid) -> Result<Option<workflow::At>, sqlx::Error> {
        sqlx::query_as!(
            workflow::At,
            "SELECT workflow_id, state_id FROM publications
              WHERE pkid = $1 AND archived_at IS NULL FOR UPDATE",
            id
        )
        .fetch_optional(conn)
        .await
    }

    /// Going live records when it really happened, once.
    async fn move_to(
        conn: &mut PgConnection,
        id: Uuid,
        to_state_id: Uuid,
    ) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE publications p
                SET state_id = ws.pkid,
                    published_at = CASE WHEN ws.code = 'published' THEN coalesce(p.published_at, now())
                                        ELSE p.published_at END
               FROM workflow_states ws
              WHERE p.pkid = $1 AND ws.pkid = $2",
            id,
            to_state_id
        )
        .execute(conn)
        .await?;
        Ok(())
    }
}

pub fn explain(constraint: &str) -> Option<&'static str> {
    Some(match constraint {
        "publications_one_per_channel" => "That video already has a publication on that channel.",
        "publications_channel_in_group" => {
            "A video goes out only on its series' primary channel or that channel's followers."
        }
        "publications_channel_on_calendar" | "publications_video_on_calendar" => {
            "The video and the channel must be on the same calendar."
        }
        "publications_in_video_group" => {
            "That video is already uploaded or live on one of its channels, so it can't move to a series on another primary channel."
        }
        "publications_platform_url_ok" => "The link must start with http:// or https://.",
        "publications_title_ok" => "Leave the title empty to use the video's working title.",
        _ => return None,
    })
}

// ===== Keeping each video's publications in its group =====

/// Adds a Draft on every live channel in each video's group that has no live publication
/// there yet: what a new video gets, and what a video gets after moving to another group.
pub async fn add_drafts(conn: &mut PgConnection, video_ids: &[Uuid]) -> Result<u64, sqlx::Error> {
    if video_ids.is_empty() {
        return Ok(0);
    }
    let at = workflow::start(&mut *conn, &KIND, None, None)
        .await
        .map_err(database_error)?;
    let done = sqlx::query!(
        "INSERT INTO publications (calendar_id, video_id, channel_id, primary_channel_id,
                                   workflow_id, state_id, visibility_id)
         SELECT v.calendar_id, v.pkid, ch.pkid, v.primary_channel_id, $2, $3,
                (SELECT pkid FROM visibilities WHERE code = 'public')
           FROM videos v
           JOIN channels ch ON ch.primary_channel_id = v.primary_channel_id AND ch.archived_at IS NULL
          WHERE v.pkid = ANY($1) AND v.archived_at IS NULL
            AND NOT EXISTS (SELECT 1 FROM publications p
                             WHERE p.video_id = v.pkid AND p.channel_id = ch.pkid
                               AND p.archived_at IS NULL)",
        video_ids,
        at.workflow_id,
        at.state_id,
    )
    .execute(conn)
    .await?;
    Ok(done.rows_affected())
}

/// Before videos move to the group of `new_primary`: archives their live publications in
/// another group while those are still in Draft or Skipped. One already uploaded, live or
/// taken down stays, so the database refuses the move (`publications_in_video_group`).
pub async fn clear_for_move(
    conn: &mut PgConnection,
    video_ids: &[Uuid],
    new_primary: Option<Uuid>,
) -> Result<(), sqlx::Error> {
    let Some(new_primary) = new_primary else {
        return Ok(());
    };
    sqlx::query!(
        "UPDATE publications p SET archived_at = now(), primary_channel_id = NULL
           FROM workflow_states ws
          WHERE p.video_id = ANY($1) AND p.archived_at IS NULL AND p.primary_channel_id <> $2
            AND ws.pkid = p.state_id AND ws.code IN ('planned', 'not_needed')",
        video_ids,
        new_primary
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Before a channel joins the group of `new_primary` (a follower re-pointed, or a primary
/// becoming a follower): archives its live publications for another group while they are
/// still in Draft or Skipped. Any other stays, so the database refuses the change.
pub async fn clear_channel_for_move(
    conn: &mut PgConnection,
    channel_id: Uuid,
    new_primary: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE publications p SET archived_at = now(), primary_channel_id = NULL
           FROM workflow_states ws
          WHERE p.channel_id = $1 AND p.archived_at IS NULL AND p.primary_channel_id <> $2
            AND ws.pkid = p.state_id AND ws.code IN ('planned', 'not_needed')",
        channel_id,
        new_primary
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// After a channel is added to a group (a new follower, or one re-pointed): a Draft on it for
/// every live video of the group still to be released. Videos already out are left alone.
pub async fn add_drafts_for_channel(
    conn: &mut PgConnection,
    channel_id: Uuid,
) -> Result<u64, sqlx::Error> {
    let videos = sqlx::query_scalar!(
        r#"SELECT v.pkid AS "pkid!" FROM planned_videos v
             JOIN channels ch ON ch.pkid = $1 AND ch.archived_at IS NULL
            WHERE v.primary_channel_id = ch.primary_channel_id AND v.archived_at IS NULL
              AND v.release_at > now()"#,
        channel_id
    )
    .fetch_all(&mut *conn)
    .await?;
    add_drafts(conn, &videos).await
}
