//! Auditor calendars: which calendars each auditor sees, and when. An auditor views every
//! calendar screen and that calendar's history on these, never changes anything, and sees
//! nothing on other calendars. Only an auditor assignment can hold rows (a database key).

use std::collections::HashMap;

use sqlx::PgConnection;
use uuid::Uuid;

use super::{channels::calendar_choices, choice, INPUT_TIME, SHOW_TIME};
use crate::{
    access::Access,
    auth::SignedIn,
    crud::{
        form::{Choice, Field, FieldKind, Input},
        list::{Column, Kind, ListDef},
        ListResource, Record, Resource,
    },
};

pub struct AuditorCalendars;

static COLUMNS: [Column; 5] = [
    Column {
        key: "auditor",
        label: "Auditor",
        sql: "u.display_name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "calendar",
        label: "Calendar",
        sql: "c.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "starts_at",
        label: "From",
        sql: "ac.starts_at",
        kind: Kind::Time,
        shown: true,
    },
    Column {
        key: "ends_at",
        label: "Until",
        sql: "ac.ends_at",
        kind: Kind::Time,
        shown: true,
    },
    Column {
        key: "current",
        label: "In force now",
        sql: "tstzrange(ac.starts_at, ac.ends_at, '[)') * tstzrange(sr.starts_at, sr.ends_at, '[)')
              * sr.employment @> now()",
        kind: Kind::Bool,
        shown: true,
    },
];

static DEF: ListDef = ListDef {
    code: "auditor_calendars",
    title: "Auditor calendars",
    from: "auditor_calendars ac
           JOIN system_roles sr ON sr.pkid = ac.system_role_id
           JOIN users u ON u.pkid = sr.user_id
           JOIN calendars c ON c.pkid = ac.calendar_id",
    id: "ac.pkid",
    live: Some("c.archived_at IS NULL"),
    columns: &COLUMNS,
    sort: &[("auditor", false), ("calendar", false), ("starts_at", true)],
};

static FIELDS: [Field; 4] = [
    Field {
        name: "system_role_id",
        label: "Auditor",
        kind: FieldKind::Choice,
        required: true,
        help: "Make someone an auditor on their user page first.",
    },
    Field {
        name: "calendar_id",
        label: "Calendar",
        kind: FieldKind::Choice,
        required: true,
        help: "",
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

impl ListResource for AuditorCalendars {
    const PATH: &'static str = "/admin/auditor-calendars";
    const DEF: &'static ListDef = &DEF;

    fn can_view(access: &Access) -> bool {
        access.is_admin()
    }

    fn can_insert(access: &Access) -> bool {
        access.is_admin()
    }
}

impl Resource for AuditorCalendars {
    const NOUN: &'static str = "auditor calendar";
    const FIELDS: &'static [Field] = &FIELDS;
    const ARCHIVE: Option<&'static str> = Some("End now");

    async fn choices(
        conn: &mut PgConnection,
        _access: &Access,
    ) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
        // Auditor assignments that haven't ended, labelled with the person and the start.
        let auditors = sqlx::query!(
            r#"SELECT sr.pkid, u.display_name || ' (auditor from ' ||
                      to_char(sr.starts_at AT TIME ZONE 'UTC', $1) || ' UTC)' AS "label!"
                 FROM system_roles sr JOIN users u ON u.pkid = sr.user_id
                WHERE sr.role = 'auditor' AND (sr.ends_at IS NULL OR sr.ends_at > now())
                ORDER BY u.display_name, sr.starts_at"#,
            SHOW_TIME
        )
        .fetch_all(&mut *conn)
        .await?;
        Ok(HashMap::from([
            (
                "system_role_id",
                auditors
                    .into_iter()
                    .map(|a| choice(a.pkid, a.label))
                    .collect(),
            ),
            ("calendar_id", calendar_choices(conn).await?),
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
            r#"SELECT u.display_name, c.name AS calendar,
                      ac.system_role_id::text AS "system_role_id!",
                      ac.calendar_id::text AS "calendar_id!",
                      to_char(ac.starts_at AT TIME ZONE $2, $3) AS "starts_at!",
                      coalesce(to_char(ac.ends_at AT TIME ZONE $2, $3), '') AS "ends_at!"
                 FROM auditor_calendars ac
                 JOIN system_roles sr ON sr.pkid = ac.system_role_id
                 JOIN users u ON u.pkid = sr.user_id
                 JOIN calendars c ON c.pkid = ac.calendar_id AND c.archived_at IS NULL
                WHERE ac.pkid = $1"#,
            id,
            zone,
            INPUT_TIME
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: format!("{} on {}", r.display_name, r.calendar),
            values: HashMap::from([
                ("system_role_id".into(), r.system_role_id),
                ("calendar_id".into(), r.calendar_id),
                ("starts_at".into(), r.starts_at),
                ("ends_at".into(), r.ends_at),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar!(
            "INSERT INTO auditor_calendars (system_role_id, calendar_id, starts_at, ends_at)
             VALUES ($1, $2, $3, $4)
             RETURNING pkid",
            input.id("system_role_id"),
            input.id("calendar_id"),
            input.time("starts_at"),
            input.time("ends_at"),
        )
        .fetch_one(conn)
        .await
    }

    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE auditor_calendars
                SET system_role_id = $2, calendar_id = $3, starts_at = $4, ends_at = $5
              WHERE pkid = $1",
            id,
            input.id("system_role_id"),
            input.id("calendar_id"),
            input.time("starts_at"),
            input.time("ends_at"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    async fn archive(conn: &mut PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
        let done = sqlx::query!(
            "UPDATE auditor_calendars SET ends_at = now()
              WHERE pkid = $1 AND starts_at < now() AND (ends_at IS NULL OR ends_at > now())",
            id
        )
        .execute(conn)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    fn explain(constraint: &str) -> Option<&'static str> {
        Some(match constraint {
            "auditor_calendars_no_overlap" => {
                "That auditor already sees that calendar for some of that time."
            }
            "auditor_calendars_dates_ok" => "The end must be after the start.",
            "auditor_calendars_auditor_only" => "Only an auditor assignment can see calendars.",
            _ => return None,
        })
    }
}
