//! Series templates: a new show or season's description, how many slots to lay out, and the
//! video template its episodes start from. The series wizard asks for the cadence.

use std::collections::HashMap;

use sqlx::{PgConnection, Postgres, QueryBuilder};
use uuid::Uuid;

use super::{template_scope, video_template_choices, SCREEN};
use crate::{
    access::{Access, Permission, Scope},
    crud::{
        form::{Choice, Field, FieldKind, Input},
        list::{Column, Kind, ListDef},
        macros::{archive_row, markdown_fields},
        write::Need,
        ListResource, Record, Resource,
    },
    planning::{can_add, can_open, viewable},
};

pub struct SeriesTemplates;

static COLUMNS: [Column; 4] = [
    Column {
        key: "calendar",
        label: "Calendar",
        sql: "c.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "name",
        label: "Series template",
        sql: "x.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "video_template",
        label: "Episodes start from",
        sql: "t.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "default_slots",
        label: "Slots",
        sql: "x.default_slots",
        kind: Kind::Int,
        shown: true,
    },
];

static DEF: ListDef = ListDef {
    code: "series_templates",
    title: "Series templates",
    from: "series_templates x
           JOIN video_templates t ON t.pkid = x.video_template_id
           JOIN calendars c ON c.pkid = x.calendar_id",
    id: "x.pkid",
    live: Some("x.archived_at IS NULL AND c.archived_at IS NULL"),
    columns: &COLUMNS,
    sort: &[("calendar", false), ("name", false)],
};

static FIELDS: [Field; 4] = [
    Field {
        name: "video_template_id",
        label: "Episodes start from",
        kind: FieldKind::Choice,
        required: true,
        help: "The video template each episode is made from. The series template lives on its calendar.",
    },
    Field {
        name: "name",
        label: "Name",
        kind: FieldKind::Text(200),
        required: true,
        help: "Such as Weekly show, or Ten-part documentary.",
    },
    Field {
        name: "default_slots",
        label: "Slots",
        kind: FieldKind::Int,
        required: true,
        help: "How many episodes the wizard lays out unless told otherwise, from 1 to 500.",
    },
    Field {
        name: "description",
        label: "Description",
        kind: FieldKind::Markdown,
        required: false,
        help: "Markdown. Copied into the new series.",
    },
];

impl ListResource for SeriesTemplates {
    const PATH: &'static str = "/series-templates";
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

impl Resource for SeriesTemplates {
    const NOUN: &'static str = "series template";
    const FIELDS: &'static [Field] = &FIELDS;

    fn need(permission: Permission, scope: Scope) -> Need {
        Need::Screen(SCREEN, permission, scope)
    }

    async fn scope(conn: &mut PgConnection, id: Uuid) -> Result<Option<Scope>, sqlx::Error> {
        let calendar = sqlx::query_scalar!(
            "SELECT x.calendar_id FROM series_templates x
               JOIN calendars c ON c.pkid = x.calendar_id AND c.archived_at IS NULL
              WHERE x.pkid = $1 AND x.archived_at IS NULL",
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(calendar.map(Scope::Calendar))
    }

    async fn insert_scope(
        conn: &mut PgConnection,
        input: &Input,
    ) -> Result<Option<Scope>, sqlx::Error> {
        template_scope(conn, input.id("video_template_id")).await
    }

    async fn choices(
        conn: &mut PgConnection,
        access: &Access,
    ) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
        Ok(HashMap::from([(
            "video_template_id",
            video_template_choices(conn, &viewable(access, SCREEN)).await?,
        )]))
    }

    async fn new_values(
        _conn: &mut PgConnection,
        _signed_in: &crate::auth::SignedIn,
    ) -> Result<HashMap<String, String>, sqlx::Error> {
        Ok(HashMap::from([("default_slots".into(), "10".into())]))
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT name, description, video_template_id::text AS "template!",
                      default_slots::text AS "slots!"
                 FROM series_templates WHERE pkid = $1 AND archived_at IS NULL"#,
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.name.clone(),
            values: HashMap::from([
                ("video_template_id".into(), r.template),
                ("name".into(), r.name),
                ("default_slots".into(), r.slots),
                ("description".into(), r.description),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar!(
            "INSERT INTO series_templates (calendar_id, video_template_id, name, default_slots,
                                           description)
             SELECT t.calendar_id, t.pkid, $2, $3, $4 FROM video_templates t WHERE t.pkid = $1
             RETURNING pkid",
            input.id("video_template_id"),
            input.text("name"),
            input.int("default_slots"),
            input.text("description"),
        )
        .fetch_one(conn)
        .await
    }

    /// The calendar never changes here, so the database refuses a template on another one.
    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE series_templates
                SET video_template_id = $2, name = $3, default_slots = $4, description = $5
              WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.id("video_template_id"),
            input.text("name"),
            input.int("default_slots"),
            input.text("description"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    archive_row!("series_templates");

    fn explain(constraint: &str) -> Option<&'static str> {
        Some(match constraint {
            "series_templates_name_unique" => {
                "That calendar already has a series template with that name."
            }
            "series_templates_default_slots_ok" => "Lay out from 1 to 500 slots.",
            "series_templates_template_on_calendar" => {
                "A series template can only use a video template on its own calendar."
            }
            _ => return None,
        })
    }

    markdown_fields!("series_templates", "description");
}
