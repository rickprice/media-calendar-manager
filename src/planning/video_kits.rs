//! The kits a video's shoots will need ('Interview kit'), usually copied from its video
//! template. Kit lists are company-wide; these rows belong to the video's calendar and the
//! Videos screen. Packages for the video's appointments are packed from them on the Packing
//! screen.

use std::collections::HashMap;

use sqlx::{PgConnection, Postgres, QueryBuilder};
use uuid::Uuid;

use super::{can_add, can_open, video_choices, video_scope, viewable};
use crate::{
    access::{Access, Permission, Scope, Screen},
    crud::{
        form::{Choice, Field, FieldKind, Input},
        list::{Column, Kind, ListDef},
        macros::archive_row,
        write::Need,
        ListResource, Record, Resource,
    },
    gear::kits::kit_list_choices,
};

pub struct VideoKits;

const SCREEN: Screen = Screen::Videos;

static COLUMNS: [Column; 4] = [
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
        key: "kit_list",
        label: "Kit list",
        sql: "p.name",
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
];

static DEF: ListDef = ListDef {
    code: "video_kits",
    title: "Video kits",
    from: "video_kits x
           JOIN planned_videos v ON v.pkid = x.video_id
           JOIN series s ON s.pkid = v.series_id
           JOIN package_templates p ON p.pkid = x.package_template_id
           JOIN calendars c ON c.pkid = x.calendar_id",
    id: "x.pkid",
    live: Some(
        "x.archived_at IS NULL AND v.archived_at IS NULL AND s.archived_at IS NULL
         AND p.archived_at IS NULL AND c.archived_at IS NULL",
    ),
    columns: &COLUMNS,
    sort: &[("release_at", false), ("kit_list", false)],
};

static FIELDS: [Field; 2] = [
    Field {
        name: "video_id",
        label: "Video",
        kind: FieldKind::Choice,
        required: true,
        help: "",
    },
    Field {
        name: "package_template_id",
        label: "Kit list",
        kind: FieldKind::Choice,
        required: true,
        help: "A kit its shoots will need, such as Interview kit.",
    },
];

impl ListResource for VideoKits {
    const PATH: &'static str = "/video-kits";
    const DEF: &'static ListDef = &DEF;

    fn can_view(access: &Access) -> bool {
        can_open(access, SCREEN)
    }

    fn can_insert(access: &Access) -> bool {
        can_add(access, SCREEN)
    }

    fn restrict(access: &Access, qb: &mut QueryBuilder<Postgres>) {
        viewable(access, SCREEN).restrict("x.calendar_id", qb);
    }
}

impl Resource for VideoKits {
    const NOUN: &'static str = "kit the video needs";
    const FIELDS: &'static [Field] = &FIELDS;
    const ARCHIVE: Option<&'static str> = Some("Not needed");

    fn need(permission: Permission, scope: Scope) -> Need {
        Need::Screen(SCREEN, permission, scope)
    }

    async fn scope(conn: &mut PgConnection, id: Uuid) -> Result<Option<Scope>, sqlx::Error> {
        let video = sqlx::query_scalar!(
            "SELECT video_id FROM video_kits WHERE pkid = $1 AND archived_at IS NULL",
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
        Ok(HashMap::from([
            (
                "video_id",
                video_choices(&mut *conn, &viewable(access, SCREEN)).await?,
            ),
            ("package_template_id", kit_list_choices(conn).await?),
        ]))
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT p.name || ' for ' || v.working_title AS "heading!",
                      x.video_id::text AS "video!", x.package_template_id::text AS "kit_list!"
                 FROM video_kits x
                 JOIN videos v ON v.pkid = x.video_id
                 JOIN package_templates p ON p.pkid = x.package_template_id
                WHERE x.pkid = $1 AND x.archived_at IS NULL"#,
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.heading,
            values: HashMap::from([
                ("video_id".into(), r.video),
                ("package_template_id".into(), r.kit_list),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar!(
            "INSERT INTO video_kits (calendar_id, video_id, package_template_id)
             SELECT v.calendar_id, v.pkid, $2 FROM videos v WHERE v.pkid = $1
             RETURNING pkid",
            input.id("video_id"),
            input.id("package_template_id"),
        )
        .fetch_one(conn)
        .await
    }

    /// The calendar never changes here, so the database refuses a video on another one.
    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE video_kits SET video_id = $2, package_template_id = $3
              WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.id("video_id"),
            input.id("package_template_id"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    archive_row!("video_kits");

    fn explain(constraint: &str) -> Option<&'static str> {
        Some(match constraint {
            "video_kits_unique" => "That video already lists that kit.",
            "video_kits_video_on_calendar" => "A kit can only move to a video on its own calendar.",
            _ => return None,
        })
    }
}
