//! Google calendars, and what goes to each: which Google calendar gets each kind of entry of
//! each of our calendars. Several can share one. Admins only; the sync itself is in `google`.

use std::collections::HashMap;

use sqlx::PgConnection;
use uuid::Uuid;

use super::choice;
use crate::{
    access::Access,
    crud::{
        form::{Choice, Field, FieldKind, Input},
        list::{Column, Kind, ListDef},
        ListResource, Record, Resource,
    },
};

pub struct GoogleCalendars;

static CALENDAR_COLUMNS: [Column; 5] = [
    Column {
        key: "name",
        label: "Name",
        sql: "g.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "address",
        label: "Calendar ID",
        sql: "g.address",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "takes_changes",
        label: "Takes changes from Google",
        sql: "g.takes_changes",
        kind: Kind::Bool,
        shown: true,
    },
    Column {
        key: "last_pulled_at",
        label: "Last read",
        sql: "g.last_pulled_at",
        kind: Kind::Time,
        shown: true,
    },
    Column {
        key: "last_error",
        label: "Problem",
        sql: "g.last_error",
        kind: Kind::Text,
        shown: true,
    },
];

static CALENDAR_DEF: ListDef = ListDef {
    code: "google_calendars",
    title: "Google calendars",
    from: "google_calendars g",
    id: "g.pkid",
    live: Some("g.archived_at IS NULL"),
    columns: &CALENDAR_COLUMNS,
    sort: &[("name", false)],
};

static CALENDAR_FIELDS: [Field; 3] = [
    Field {
        name: "name",
        label: "Name",
        kind: FieldKind::Text(200),
        required: true,
        help: "What to call it here, such as Shoots.",
    },
    Field {
        name: "address",
        label: "Calendar ID",
        kind: FieldKind::Text(300),
        required: true,
        help:
            "In Google Calendar: the calendar's Settings, under Integrate calendar. Usually ends \
               in @group.calendar.google.com. Share the calendar with the server's account first \
               (Admin > Settings shows its address).",
    },
    Field {
        name: "takes_changes",
        label: "Changes made in Google change shoots here",
        kind: FieldKind::Bool,
        required: false,
        help: "Anyone who can edit this calendar in Google can then move shoots and edit their \
               names, places and notes. Off: whatever is changed in Google is put back. Releases \
               and deadlines are always put back.",
    },
];

impl ListResource for GoogleCalendars {
    const PATH: &'static str = "/admin/google-calendars";
    const DEF: &'static ListDef = &CALENDAR_DEF;

    fn can_view(access: &Access) -> bool {
        access.is_admin()
    }

    fn can_insert(access: &Access) -> bool {
        access.is_admin()
    }
}

impl Resource for GoogleCalendars {
    const NOUN: &'static str = "Google calendar";
    const FIELDS: &'static [Field] = &CALENDAR_FIELDS;
    const ARCHIVE: Option<&'static str> = Some("Archive (takes its events off Google)");

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            "SELECT name, address, takes_changes FROM google_calendars
              WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.name.clone(),
            values: HashMap::from([
                ("name".into(), r.name),
                ("address".into(), r.address),
                ("takes_changes".into(), r.takes_changes.to_string()),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar!(
            "INSERT INTO google_calendars (name, address, takes_changes) VALUES ($1, $2, $3)
             RETURNING pkid",
            input.text("name"),
            input.text("address"),
            input.bool("takes_changes"),
        )
        .fetch_one(conn)
        .await
    }

    /// Another address means reading that calendar from the start.
    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE google_calendars
                SET name = $2, address = $3, takes_changes = $4,
                    sync_token = CASE WHEN address = $3 THEN sync_token END
              WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.text("name"),
            input.text("address"),
            input.bool("takes_changes"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    /// What went to it stops too, so the next push takes its events off.
    async fn archive(conn: &mut PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
        sqlx::query!(
            "UPDATE google_routes SET archived_at = now()
              WHERE google_calendar_id = $1 AND archived_at IS NULL",
            id
        )
        .execute(&mut *conn)
        .await?;
        let done = sqlx::query!(
            "UPDATE google_calendars SET archived_at = now()
              WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .execute(conn)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    fn explain(constraint: &str) -> Option<&'static str> {
        Some(match constraint {
            "google_calendars_address_ok" => {
                "Give the calendar's ID as Google shows it, such as \
                 abc123@group.calendar.google.com."
            }
            "google_calendars_address_unique" => {
                "That Google calendar is already here. Any number of things can go to it: add \
                 them under What goes to each."
            }
            "google_events_on_google_calendar" => {
                "The app has put events on that calendar, so its ID can't change. Add the other \
                 one, and send things there instead."
            }
            _ => return None,
        })
    }
}

pub struct GoogleRoutes;

static ROUTE_COLUMNS: [Column; 3] = [
    Column {
        key: "calendar",
        label: "Calendar",
        sql: "c.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "what",
        label: "What",
        sql: "k.label",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "google_calendar",
        label: "Google calendar",
        sql: "g.name",
        kind: Kind::Text,
        shown: true,
    },
];

static ROUTE_DEF: ListDef = ListDef {
    code: "google_routes",
    title: "What goes to Google",
    from: "google_routes r
           JOIN calendars c ON c.pkid = r.calendar_id
           JOIN google_entry_groups k ON k.pkid = r.group_id
           JOIN google_calendars g ON g.pkid = r.google_calendar_id",
    id: "r.pkid",
    live: Some("r.archived_at IS NULL AND c.archived_at IS NULL AND g.archived_at IS NULL"),
    columns: &ROUTE_COLUMNS,
    sort: &[("calendar", false), ("what", false)],
};

static ROUTE_FIELDS: [Field; 3] = [
    Field {
        name: "calendar_id",
        label: "Calendar",
        kind: FieldKind::Choice,
        required: true,
        help: "",
    },
    Field {
        name: "group_id",
        label: "What",
        kind: FieldKind::Choice,
        required: true,
        help: "",
    },
    Field {
        name: "google_calendar_id",
        label: "Google calendar",
        kind: FieldKind::Choice,
        required: true,
        help: "One Google calendar can get everything, or each kind its own. Everyone the Google \
               calendar is shared with sees what goes there, shoot notes included.",
    },
];

impl ListResource for GoogleRoutes {
    const PATH: &'static str = "/admin/google-routes";
    const DEF: &'static ListDef = &ROUTE_DEF;

    fn can_view(access: &Access) -> bool {
        access.is_admin()
    }

    fn can_insert(access: &Access) -> bool {
        access.is_admin()
    }
}

impl Resource for GoogleRoutes {
    const NOUN: &'static str = "route";
    const FIELDS: &'static [Field] = &ROUTE_FIELDS;
    const ARCHIVE: Option<&'static str> = Some("Stop sending (takes these off Google)");

    async fn choices(
        conn: &mut PgConnection,
        _access: &Access,
    ) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
        let calendars = sqlx::query!(
            "SELECT pkid, name FROM calendars WHERE archived_at IS NULL ORDER BY lower(name)"
        )
        .fetch_all(&mut *conn)
        .await?;
        let groups =
            sqlx::query!("SELECT pkid, label FROM google_entry_groups ORDER BY sort_order")
                .fetch_all(&mut *conn)
                .await?;
        let google = sqlx::query!(
            "SELECT pkid, name FROM google_calendars WHERE archived_at IS NULL ORDER BY lower(name)"
        )
        .fetch_all(conn)
        .await?;
        Ok(HashMap::from([
            (
                "calendar_id",
                calendars
                    .into_iter()
                    .map(|c| choice(c.pkid, c.name))
                    .collect(),
            ),
            (
                "group_id",
                groups
                    .into_iter()
                    .map(|g| choice(g.pkid, g.label))
                    .collect(),
            ),
            (
                "google_calendar_id",
                google.into_iter().map(|g| choice(g.pkid, g.name)).collect(),
            ),
        ]))
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT r.calendar_id, r.group_id, r.google_calendar_id,
                      c.name || ': ' || k.label AS "title!"
                 FROM google_routes r
                 JOIN calendars c ON c.pkid = r.calendar_id
                 JOIN google_entry_groups k ON k.pkid = r.group_id
                WHERE r.pkid = $1 AND r.archived_at IS NULL"#,
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.title,
            values: HashMap::from([
                ("calendar_id".into(), r.calendar_id.to_string()),
                ("group_id".into(), r.group_id.to_string()),
                (
                    "google_calendar_id".into(),
                    r.google_calendar_id.to_string(),
                ),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar!(
            "INSERT INTO google_routes (calendar_id, group_id, google_calendar_id)
             VALUES ($1, $2, $3) RETURNING pkid",
            input.id("calendar_id"),
            input.id("group_id"),
            input.id("google_calendar_id"),
        )
        .fetch_one(conn)
        .await
    }

    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE google_routes SET calendar_id = $2, group_id = $3, google_calendar_id = $4
              WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.id("calendar_id"),
            input.id("group_id"),
            input.id("google_calendar_id"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    async fn archive(conn: &mut PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
        let done = sqlx::query!(
            "UPDATE google_routes SET archived_at = now() WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .execute(conn)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    fn explain(constraint: &str) -> Option<&'static str> {
        (constraint == "google_routes_unique")
            .then_some("Those already go to a Google calendar. Change that one instead.")
    }
}
