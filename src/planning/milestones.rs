//! Milestones: points a video must reach, counted back from its finish ("Script locked, 10 days
//! before"). The due date is never stored, so moving the release moves it.

use std::collections::HashMap;

use sqlx::{PgConnection, Postgres, QueryBuilder};
use uuid::Uuid;

use super::{can_add, can_open, video_choices, video_scope, viewable};
use crate::{
    access::{Access, Permission, Scope, Screen},
    admin::INPUT_TIME,
    crud::{
        form::{Choice, Field, FieldKind, Input},
        list::{Column, Kind, ListDef},
        write::Need,
        ListResource, Record, Resource,
    },
};

pub struct Milestones;

const SCREEN: Screen = Screen::Milestones;

static COLUMNS: [Column; 7] = [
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
        key: "name",
        label: "Milestone",
        sql: "m.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "before_finish",
        label: "Before finish",
        sql: "m.before_finish::text",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "due_at",
        label: "Due",
        sql: "local_to_utc(v.finish_local - m.before_finish, v.zone)",
        kind: Kind::Time,
        shown: true,
    },
    Column {
        key: "done_at",
        label: "Done",
        sql: "m.done_at",
        kind: Kind::Time,
        shown: true,
    },
    Column {
        key: "is_done",
        label: "Is done",
        sql: "m.done_at IS NOT NULL",
        kind: Kind::Bool,
        shown: false,
    },
];

static DEF: ListDef = ListDef {
    code: "milestones",
    title: "Milestones",
    from: "milestones m
           JOIN planned_videos v ON v.pkid = m.video_id
           JOIN series s ON s.pkid = v.series_id
           JOIN calendars c ON c.pkid = m.calendar_id",
    id: "m.pkid",
    live: Some(
        "m.archived_at IS NULL AND v.archived_at IS NULL AND s.archived_at IS NULL
         AND c.archived_at IS NULL",
    ),
    columns: &COLUMNS,
    sort: &[("due_at", false)],
};

static FIELDS: [Field; 4] = [
    Field {
        name: "video_id",
        label: "Video",
        kind: FieldKind::Choice,
        required: true,
        help: "",
    },
    Field {
        name: "name",
        label: "Milestone",
        kind: FieldKind::Text(200),
        required: true,
        help: "Such as Script locked, or Picture lock.",
    },
    Field {
        name: "before_finish",
        label: "Due before the finish",
        kind: FieldKind::Duration,
        required: true,
        help: "How long before the video's finish it is due, such as 10 days. 0 is at the finish.",
    },
    Field {
        name: "done_at",
        label: "Done (optional)",
        kind: FieldKind::Time,
        required: false,
        help: "When it actually happened.",
    },
];

impl ListResource for Milestones {
    const PATH: &'static str = "/milestones";
    const DEF: &'static ListDef = &DEF;

    fn can_view(access: &Access) -> bool {
        can_open(access, SCREEN)
    }

    fn can_insert(access: &Access) -> bool {
        can_add(access, SCREEN)
    }

    fn restrict(access: &Access, qb: &mut QueryBuilder<Postgres>) {
        viewable(access, SCREEN).restrict("m.calendar_id", qb);
    }
}

impl Resource for Milestones {
    const NOUN: &'static str = "milestone";
    const FIELDS: &'static [Field] = &FIELDS;

    fn need(permission: Permission, scope: Scope) -> Need {
        Need::Screen(SCREEN, permission, scope)
    }

    async fn scope(conn: &mut PgConnection, id: Uuid) -> Result<Option<Scope>, sqlx::Error> {
        let video = sqlx::query_scalar!(
            "SELECT video_id FROM milestones WHERE pkid = $1 AND archived_at IS NULL",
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
        Ok(HashMap::from([(
            "video_id",
            video_choices(conn, &viewable(access, SCREEN)).await?,
        )]))
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT name, video_id::text AS "video_id!", before_finish::text AS "before_finish!",
                      coalesce(to_char(done_at AT TIME ZONE $2, $3), '') AS "done_at!"
                 FROM milestones WHERE pkid = $1 AND archived_at IS NULL"#,
            id,
            zone,
            INPUT_TIME
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.name.clone(),
            values: HashMap::from([
                ("video_id".into(), r.video_id),
                ("name".into(), r.name),
                ("before_finish".into(), r.before_finish),
                ("done_at".into(), r.done_at),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar!(
            "INSERT INTO milestones (calendar_id, video_id, name, before_finish, done_at)
             SELECT v.calendar_id, v.pkid, $2, $3::text::interval, $4 FROM videos v WHERE v.pkid = $1
             RETURNING pkid",
            input.id("video_id"),
            input.text("name"),
            input.opt_text("before_finish"),
            input.time("done_at"),
        )
        .fetch_one(conn)
        .await
    }

    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE milestones
                SET video_id = $2, name = $3, before_finish = $4::text::interval, done_at = $5
              WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.id("video_id"),
            input.text("name"),
            input.opt_text("before_finish"),
            input.time("done_at"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    async fn archive(conn: &mut PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
        let done = sqlx::query!(
            "UPDATE milestones SET archived_at = now() WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .execute(conn)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    fn explain(constraint: &str) -> Option<&'static str> {
        Some(match constraint {
            "milestones_name_unique" => "That video already has a milestone with that name.",
            "milestones_before_finish_ok" => "A milestone is due at or before the finish.",
            "milestones_video_on_calendar" => {
                "A milestone can only move to a video on its own calendar."
            }
            _ => return None,
        })
    }
}
