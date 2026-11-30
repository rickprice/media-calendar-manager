//! Company-wide grants: a group holds a role everywhere, from a start to an optional end.
//! Grants are never archived; they end.

use std::collections::HashMap;

use sqlx::PgConnection;
use uuid::Uuid;

use super::{choice, INPUT_TIME};
use crate::{
    access::Access,
    auth::SignedIn,
    crud::{
        form::{Choice, Field, FieldKind, Input},
        list::{Column, Kind, ListDef},
        ListResource, Record, Resource,
    },
};

pub struct Grants;

static COLUMNS: [Column; 5] = [
    Column {
        key: "group_name",
        label: "Group",
        sql: "gr.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "role_name",
        label: "Role",
        sql: "r.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "starts_at",
        label: "From",
        sql: "g.starts_at",
        kind: Kind::Time,
        shown: true,
    },
    Column {
        key: "ends_at",
        label: "Until",
        sql: "g.ends_at",
        kind: Kind::Time,
        shown: true,
    },
    Column {
        key: "current",
        label: "In force now",
        sql: "tstzrange(g.starts_at, g.ends_at, '[)') @> now()",
        kind: Kind::Bool,
        shown: true,
    },
];

static DEF: ListDef = ListDef {
    code: "company_grants",
    title: "Grants",
    from: "company_grants g
           JOIN groups gr ON gr.pkid = g.group_id
           JOIN roles r ON r.pkid = g.role_id",
    id: "g.pkid",
    // A grant on an archived group or role gives nothing, so normal pages leave it out.
    live: Some("gr.archived_at IS NULL AND r.archived_at IS NULL"),
    columns: &COLUMNS,
    sort: &[
        ("group_name", false),
        ("role_name", false),
        ("starts_at", true),
    ],
};

static FIELDS: [Field; 4] = [
    Field {
        name: "group_id",
        label: "Group",
        kind: FieldKind::Choice,
        required: true,
        help: "",
    },
    Field {
        name: "role_id",
        label: "Role",
        kind: FieldKind::Choice,
        required: true,
        help: "Its members can use the role's screens everywhere in the company.",
    },
    Field {
        name: "starts_at",
        label: "From",
        kind: FieldKind::Time,
        required: true,
        help: "",
    },
    Field {
        name: "ends_at",
        label: "Until (optional)",
        kind: FieldKind::Time,
        required: false,
        help: "",
    },
];

impl ListResource for Grants {
    const PATH: &'static str = "/admin/grants";
    const DEF: &'static ListDef = &DEF;

    fn can_view(access: &Access) -> bool {
        access.is_admin()
    }

    fn can_insert(access: &Access) -> bool {
        access.is_admin()
    }
}

impl Resource for Grants {
    const NOUN: &'static str = "grant";
    const FIELDS: &'static [Field] = &FIELDS;
    const ARCHIVE: Option<&'static str> = Some("End now");

    async fn choices(
        conn: &mut PgConnection,
        _access: &Access,
    ) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
        let groups = sqlx::query!(
            "SELECT pkid, name FROM groups WHERE archived_at IS NULL ORDER BY lower(name)"
        )
        .fetch_all(&mut *conn)
        .await?;
        let roles = sqlx::query!(
            "SELECT pkid, name FROM roles WHERE archived_at IS NULL ORDER BY lower(name)"
        )
        .fetch_all(&mut *conn)
        .await?;
        Ok(HashMap::from([
            (
                "group_id",
                groups.into_iter().map(|g| choice(g.pkid, g.name)).collect(),
            ),
            (
                "role_id",
                roles.into_iter().map(|r| choice(r.pkid, r.name)).collect(),
            ),
        ]))
    }

    async fn new_values(
        conn: &mut PgConnection,
        signed_in: &SignedIn,
    ) -> Result<HashMap<String, String>, sqlx::Error> {
        let now = sqlx::query_scalar!(
            r#"SELECT to_char(now() AT TIME ZONE $1, $2) AS "now!""#,
            signed_in.user.time_zone,
            INPUT_TIME
        )
        .fetch_one(conn)
        .await?;
        Ok(HashMap::from([("starts_at".to_string(), now)]))
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT gr.name AS group_name, r.name AS role_name,
                      g.group_id::text AS "group_id!", g.role_id::text AS "role_id!",
                      to_char(g.starts_at AT TIME ZONE $2, $3) AS "starts_at!",
                      coalesce(to_char(g.ends_at AT TIME ZONE $2, $3), '') AS "ends_at!"
                 FROM company_grants g
                 JOIN groups gr ON gr.pkid = g.group_id AND gr.archived_at IS NULL
                 JOIN roles r ON r.pkid = g.role_id AND r.archived_at IS NULL
                WHERE g.pkid = $1"#,
            id,
            zone,
            INPUT_TIME
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: format!("{} as {}", r.group_name, r.role_name),
            values: HashMap::from([
                ("group_id".into(), r.group_id),
                ("role_id".into(), r.role_id),
                ("starts_at".into(), r.starts_at),
                ("ends_at".into(), r.ends_at),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar!(
            "INSERT INTO company_grants (group_id, role_id, starts_at, ends_at)
             VALUES ($1, $2, $3, $4)
             RETURNING pkid",
            input.id("group_id"),
            input.id("role_id"),
            input.time("starts_at"),
            input.time("ends_at"),
        )
        .fetch_one(conn)
        .await
    }

    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE company_grants SET group_id = $2, role_id = $3, starts_at = $4, ends_at = $5
              WHERE pkid = $1",
            id,
            input.id("group_id"),
            input.id("role_id"),
            input.time("starts_at"),
            input.time("ends_at"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    /// Ends a grant that is in force now. One that hasn't started yet is changed by its dates.
    async fn archive(conn: &mut PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
        let done = sqlx::query!(
            "UPDATE company_grants SET ends_at = now()
              WHERE pkid = $1 AND starts_at < now() AND (ends_at IS NULL OR ends_at > now())",
            id
        )
        .execute(conn)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    fn explain(constraint: &str) -> Option<&'static str> {
        Some(match constraint {
            "company_grants_no_overlap" => {
                "That group already holds that role for some of that time."
            }
            "company_grants_dates_ok" => "The end must be after the start.",
            _ => return None,
        })
    }
}
