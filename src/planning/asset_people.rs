//! People in footage: who is seen or heard in a piece of footage that didn't come from one of
//! the company's shoots (stock, found footage, a clip someone sent). A shoot's booked people
//! come with its footage already. Each person named here needs a signed talent release in
//! force before any video using the footage can go out. The Assets screen governs it, on the
//! asset's calendar.

use std::collections::HashMap;

use sqlx::{PgConnection, Postgres, QueryBuilder};
use uuid::Uuid;

use super::{
    assets::{asset_choices, asset_scope},
    can_add, can_open, choice, viewable,
};
use crate::{
    access::{Access, Permission, Scope, Screen},
    crud::{
        form::{Adder, Choice, Field, FieldKind, Input},
        list::{Column, Kind, ListDef},
        write::Need,
        ListResource, Record, Resource,
    },
};

const SCREEN: Screen = Screen::Assets;

pub struct AssetPeople;

static COLUMNS: [Column; 3] = [
    Column {
        key: "asset",
        label: "Footage",
        sql: "a.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "talent",
        label: "Person",
        sql: "t.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "release",
        label: "Release",
        sql: "CASE r.status WHEN 'ok' THEN 'In hand' WHEN 'expired' THEN 'Expired'
                   ELSE 'Missing' END",
        kind: Kind::Text,
        shown: true,
    },
];

static DEF: ListDef = ListDef {
    code: "asset_talent",
    title: "People in footage",
    from: "asset_talent x
           JOIN assets a ON a.pkid = x.asset_id
           JOIN talent t ON t.pkid = x.talent_id
           JOIN talent_release_status r ON r.talent_id = x.talent_id",
    id: "x.pkid",
    live: Some("x.archived_at IS NULL AND a.archived_at IS NULL"),
    columns: &COLUMNS,
    sort: &[("asset", false), ("talent", false)],
};

static FIELDS: [Field; 2] = [
    Field {
        name: "asset_id",
        label: "Footage",
        kind: FieldKind::Choice,
        required: true,
        help: "",
    },
    Field {
        name: "talent_id",
        label: "Person",
        kind: FieldKind::Choice,
        required: true,
        help: "Someone seen or heard in it. New people go on the Talent list first.",
    },
];

impl ListResource for AssetPeople {
    const PATH: &'static str = "/asset-people";
    const DEF: &'static ListDef = &DEF;

    fn can_view(access: &Access) -> bool {
        can_open(access, SCREEN)
    }

    fn can_insert(access: &Access) -> bool {
        can_add(access, SCREEN)
    }

    fn restrict(access: &Access, qb: &mut QueryBuilder<Postgres>) {
        viewable(access, SCREEN).restrict("a.calendar_id", qb);
    }
}

impl Resource for AssetPeople {
    const NOUN: &'static str = "person in footage";
    const FIELDS: &'static [Field] = &FIELDS;
    const ADDERS: &'static [Adder] = &[crate::shoots::company::ADD_TALENT];
    const ARCHIVE: Option<&'static str> = Some("Not in it after all");

    fn need(permission: Permission, scope: Scope) -> Need {
        Need::Screen(SCREEN, permission, scope)
    }

    async fn scope(conn: &mut PgConnection, id: Uuid) -> Result<Option<Scope>, sqlx::Error> {
        let asset = sqlx::query_scalar!(
            "SELECT asset_id FROM asset_talent WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .fetch_optional(&mut *conn)
        .await?;
        asset_scope(conn, asset).await
    }

    async fn insert_scope(
        conn: &mut PgConnection,
        input: &Input,
    ) -> Result<Option<Scope>, sqlx::Error> {
        asset_scope(conn, input.id("asset_id")).await
    }

    async fn choices(
        conn: &mut PgConnection,
        access: &Access,
    ) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
        let people = sqlx::query!(
            "SELECT pkid, name FROM talent WHERE archived_at IS NULL ORDER BY lower(name), created_at"
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|t| choice(t.pkid, t.name))
        .collect();
        Ok(HashMap::from([
            (
                "asset_id",
                asset_choices(conn, &viewable(access, SCREEN)).await?,
            ),
            ("talent_id", people),
        ]))
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT t.name || ' in ' || a.name AS "title!", x.asset_id::text AS "asset_id!",
                      x.talent_id::text AS "talent_id!"
                 FROM asset_talent x
                 JOIN assets a ON a.pkid = x.asset_id
                 JOIN talent t ON t.pkid = x.talent_id
                WHERE x.pkid = $1 AND x.archived_at IS NULL"#,
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.title,
            values: HashMap::from([
                ("asset_id".into(), r.asset_id),
                ("talent_id".into(), r.talent_id),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar!(
            "INSERT INTO asset_talent (asset_id, talent_id) VALUES ($1, $2) RETURNING pkid",
            input.id("asset_id"),
            input.id("talent_id"),
        )
        .fetch_one(conn)
        .await
    }

    /// The footage stays as it is: the access check was made on its calendar.
    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE asset_talent SET talent_id = $2 WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.id("talent_id"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    async fn archive(conn: &mut PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
        let done = sqlx::query!(
            "UPDATE asset_talent SET archived_at = now() WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .execute(conn)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    fn explain(constraint: &str) -> Option<&'static str> {
        Some(match constraint {
            "asset_talent_once" => "That person is already listed in that footage.",
            _ => return None,
        })
    }
}
