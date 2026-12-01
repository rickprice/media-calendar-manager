//! Calendars: the top of the content tree. Each holds channels, series and videos, and access
//! is granted on it. Only admins manage them.

use std::collections::HashMap;

use sqlx::PgConnection;
use uuid::Uuid;

use crate::{
    access::Access,
    crud::{
        form::{Field, FieldKind, Input},
        list::{Column, Kind, ListDef},
        ListResource, Record, Resource,
    },
    folders::{self, Owner},
};

pub struct Calendars;

static COLUMNS: [Column; 5] = [
    Column {
        key: "name",
        label: "Name",
        sql: "c.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "channels",
        label: "Channels",
        sql: "(SELECT count(*) FROM channels ch WHERE ch.calendar_id = c.pkid AND ch.archived_at IS NULL)",
        kind: Kind::Int,
        shown: true,
    },
    Column {
        key: "series",
        label: "Series",
        sql: "(SELECT count(*) FROM series s WHERE s.calendar_id = c.pkid AND s.archived_at IS NULL)",
        kind: Kind::Int,
        shown: true,
    },
    Column {
        key: "description",
        label: "Description",
        sql: "c.description",
        kind: Kind::Text,
        shown: false,
    },
    Column {
        key: "created_at",
        label: "Created",
        sql: "c.created_at",
        kind: Kind::Time,
        shown: false,
    },
];

static DEF: ListDef = ListDef {
    code: "calendars",
    title: "Calendars",
    from: "calendars c",
    id: "c.pkid",
    live: Some("c.archived_at IS NULL"),
    columns: &COLUMNS,
    sort: &[("name", false)],
};

static FIELDS: [Field; 3] = [
    Field {
        name: "name",
        label: "Name",
        kind: FieldKind::Text(100),
        required: true,
        help: "Such as Main brand, or Client: Acme.",
    },
    Field {
        name: "description",
        label: "Description",
        kind: FieldKind::Markdown,
        required: false,
        help: "What this calendar is for. Markdown.",
    },
    folders::FIELD,
];

impl ListResource for Calendars {
    const PATH: &'static str = "/admin/calendars";
    const DEF: &'static ListDef = &DEF;

    fn can_view(access: &Access) -> bool {
        access.is_admin()
    }

    fn can_insert(access: &Access) -> bool {
        access.is_admin()
    }
}

impl Resource for Calendars {
    const NOUN: &'static str = "calendar";
    const FIELDS: &'static [Field] = &FIELDS;

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT name, description, coalesce(folder_path, '') AS "folder_path!"
                 FROM calendars WHERE pkid = $1 AND archived_at IS NULL"#,
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.name.clone(),
            values: HashMap::from([
                ("name".into(), r.name),
                ("description".into(), r.description),
                ("folder_path".into(), r.folder_path),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        let folder = folders::typed(&mut *conn, input).await?;
        let id = sqlx::query_scalar!(
            "INSERT INTO calendars (name, description) VALUES ($1, $2) RETURNING pkid",
            input.text("name"),
            input.text("description"),
        )
        .fetch_one(&mut *conn)
        .await?;
        folders::save(conn, Owner::Calendar, id, folder).await?;
        Ok(id)
    }

    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        let folder = folders::typed(&mut *conn, input).await?;
        sqlx::query!(
            "UPDATE calendars SET name = $2, description = $3
              WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.text("name"),
            input.text("description"),
        )
        .execute(&mut *conn)
        .await?;
        folders::save(conn, Owner::Calendar, id, folder).await
    }

    /// An archived calendar's grants give nothing, and its channels and videos drop out of
    /// normal pages. Nothing under it is touched.
    async fn archive(conn: &mut PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
        let done = sqlx::query!(
            "UPDATE calendars SET archived_at = now() WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .execute(conn)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    fn explain(constraint: &str) -> Option<&'static str> {
        Some(match constraint {
            "calendars_name_unique" => "There is already a calendar with that name.",
            c if folders::is_folder_constraint(c) => folders::REFUSED,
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
            "SELECT description FROM calendars WHERE pkid = $1 AND archived_at IS NULL FOR UPDATE",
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
                "UPDATE calendars SET description = $2 WHERE pkid = $1",
                id,
                text
            )
            .execute(conn)
            .await?;
        }
        Ok(())
    }
}
