//! Calendar and channel grants: a group holds a role on one whole calendar, or on one channel,
//! from a start to an optional end. Two tables, so no grant has an optional target. Grants
//! are never archived; they end.

use std::collections::HashMap;

use sqlx::PgConnection;
use uuid::Uuid;

use super::{channels::calendar_choices, choice, INPUT_TIME};
use crate::{
    access::Access,
    auth::SignedIn,
    crud::{
        form::{Choice, Field, FieldKind, Input},
        list::{Column, Kind, ListDef},
        ListResource, Record, Resource,
    },
};

/// Groups and roles that can be granted.
async fn group_and_role_choices(
    conn: &mut PgConnection,
) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
    let groups = sqlx::query!(
        "SELECT pkid, name FROM groups WHERE archived_at IS NULL ORDER BY lower(name)"
    )
    .fetch_all(&mut *conn)
    .await?;
    let roles =
        sqlx::query!("SELECT pkid, name FROM roles WHERE archived_at IS NULL ORDER BY lower(name)")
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

async fn starting_now(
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

const fn field(name: &'static str, label: &'static str, kind: FieldKind, required: bool) -> Field {
    Field {
        name,
        label,
        kind,
        required,
        help: "",
    }
}

const fn column(key: &'static str, label: &'static str, sql: &'static str, kind: Kind) -> Column {
    Column {
        key,
        label,
        sql,
        kind,
        shown: true,
    }
}

// ===== On a calendar =====

pub struct CalendarGrants;

static CALENDAR_COLUMNS: [Column; 6] = [
    column("calendar", "Calendar", "c.name", Kind::Text),
    column("group_name", "Group", "gr.name", Kind::Text),
    column("role_name", "Role", "r.name", Kind::Text),
    column("starts_at", "From", "g.starts_at", Kind::Time),
    column("ends_at", "Until", "g.ends_at", Kind::Time),
    column(
        "current",
        "In force now",
        "tstzrange(g.starts_at, g.ends_at, '[)') @> now()",
        Kind::Bool,
    ),
];

static CALENDAR_DEF: ListDef = ListDef {
    code: "calendar_grants",
    title: "Calendar grants",
    from: "calendar_grants g
           JOIN calendars c ON c.pkid = g.calendar_id
           JOIN groups gr ON gr.pkid = g.group_id
           JOIN roles r ON r.pkid = g.role_id",
    id: "g.pkid",
    live: Some("c.archived_at IS NULL AND gr.archived_at IS NULL AND r.archived_at IS NULL"),
    columns: &CALENDAR_COLUMNS,
    sort: &[
        ("calendar", false),
        ("group_name", false),
        ("starts_at", true),
    ],
};

static CALENDAR_FIELDS: [Field; 5] = [
    field("calendar_id", "Calendar", FieldKind::Choice, true),
    field("group_id", "Group", FieldKind::Choice, true),
    Field {
        name: "role_id",
        label: "Role",
        kind: FieldKind::Choice,
        required: true,
        help: "Its members can use the role's screens on this calendar and all its channels.",
    },
    field("starts_at", "From", FieldKind::Time, true),
    field("ends_at", "Until (optional)", FieldKind::Time, false),
];

impl ListResource for CalendarGrants {
    const PATH: &'static str = "/admin/calendar-grants";
    const DEF: &'static ListDef = &CALENDAR_DEF;

    fn can_view(access: &Access) -> bool {
        access.is_admin()
    }

    fn can_insert(access: &Access) -> bool {
        access.is_admin()
    }
}

impl Resource for CalendarGrants {
    const NOUN: &'static str = "calendar grant";
    const FIELDS: &'static [Field] = &CALENDAR_FIELDS;
    const ARCHIVE: Option<&'static str> = Some("End now");

    async fn choices(
        conn: &mut PgConnection,
        _access: &Access,
    ) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
        let mut choices = group_and_role_choices(&mut *conn).await?;
        choices.insert("calendar_id", calendar_choices(conn).await?);
        Ok(choices)
    }

    async fn new_values(
        conn: &mut PgConnection,
        signed_in: &SignedIn,
    ) -> Result<HashMap<String, String>, sqlx::Error> {
        starting_now(conn, signed_in).await
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT c.name AS calendar, gr.name AS group_name, r.name AS role_name,
                      g.calendar_id::text AS "calendar_id!",
                      g.group_id::text AS "group_id!", g.role_id::text AS "role_id!",
                      to_char(g.starts_at AT TIME ZONE $2, $3) AS "starts_at!",
                      coalesce(to_char(g.ends_at AT TIME ZONE $2, $3), '') AS "ends_at!"
                 FROM calendar_grants g
                 JOIN calendars c ON c.pkid = g.calendar_id AND c.archived_at IS NULL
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
            title: format!("{} as {} on {}", r.group_name, r.role_name, r.calendar),
            values: HashMap::from([
                ("calendar_id".into(), r.calendar_id),
                ("group_id".into(), r.group_id),
                ("role_id".into(), r.role_id),
                ("starts_at".into(), r.starts_at),
                ("ends_at".into(), r.ends_at),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar!(
            "INSERT INTO calendar_grants (calendar_id, group_id, role_id, starts_at, ends_at)
             VALUES ($1, $2, $3, $4, $5)
             RETURNING pkid",
            input.id("calendar_id"),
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
            "UPDATE calendar_grants
                SET calendar_id = $2, group_id = $3, role_id = $4, starts_at = $5, ends_at = $6
              WHERE pkid = $1",
            id,
            input.id("calendar_id"),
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
            "UPDATE calendar_grants SET ends_at = now()
              WHERE pkid = $1 AND starts_at < now() AND (ends_at IS NULL OR ends_at > now())",
            id
        )
        .execute(conn)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    fn explain(constraint: &str) -> Option<&'static str> {
        Some(match constraint {
            "calendar_grants_no_overlap" => {
                "That group already holds that role on that calendar for some of that time."
            }
            "calendar_grants_dates_ok" => "The end must be after the start.",
            _ => return None,
        })
    }
}

// ===== On a channel =====

pub struct ChannelGrants;

static CHANNEL_COLUMNS: [Column; 7] = [
    column("calendar", "Calendar", "c.name", Kind::Text),
    column("channel", "Channel", "ch.name", Kind::Text),
    column("group_name", "Group", "gr.name", Kind::Text),
    column("role_name", "Role", "r.name", Kind::Text),
    column("starts_at", "From", "g.starts_at", Kind::Time),
    column("ends_at", "Until", "g.ends_at", Kind::Time),
    column(
        "current",
        "In force now",
        "tstzrange(g.starts_at, g.ends_at, '[)') @> now()",
        Kind::Bool,
    ),
];

static CHANNEL_DEF: ListDef = ListDef {
    code: "channel_grants",
    title: "Channel grants",
    from: "channel_grants g
           JOIN calendars c ON c.pkid = g.calendar_id
           JOIN channels ch ON ch.pkid = g.channel_id
           JOIN groups gr ON gr.pkid = g.group_id
           JOIN roles r ON r.pkid = g.role_id",
    id: "g.pkid",
    live: Some(
        "c.archived_at IS NULL AND ch.archived_at IS NULL AND gr.archived_at IS NULL
         AND r.archived_at IS NULL",
    ),
    columns: &CHANNEL_COLUMNS,
    sort: &[
        ("calendar", false),
        ("channel", false),
        ("group_name", false),
        ("starts_at", true),
    ],
};

static CHANNEL_FIELDS: [Field; 5] = [
    field("channel_id", "Channel", FieldKind::Choice, true),
    field("group_id", "Group", FieldKind::Choice, true),
    Field {
        name: "role_id",
        label: "Role",
        kind: FieldKind::Choice,
        required: true,
        help: "Its members can use the role's screens on this channel only.",
    },
    field("starts_at", "From", FieldKind::Time, true),
    field("ends_at", "Until (optional)", FieldKind::Time, false),
];

impl ListResource for ChannelGrants {
    const PATH: &'static str = "/admin/channel-grants";
    const DEF: &'static ListDef = &CHANNEL_DEF;

    fn can_view(access: &Access) -> bool {
        access.is_admin()
    }

    fn can_insert(access: &Access) -> bool {
        access.is_admin()
    }
}

impl Resource for ChannelGrants {
    const NOUN: &'static str = "channel grant";
    const FIELDS: &'static [Field] = &CHANNEL_FIELDS;
    const ARCHIVE: Option<&'static str> = Some("End now");

    async fn choices(
        conn: &mut PgConnection,
        _access: &Access,
    ) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
        let mut choices = group_and_role_choices(&mut *conn).await?;
        let channels = sqlx::query!(
            r#"SELECT ch.pkid, c.name || ': ' || ch.name AS "label!"
                 FROM channels ch JOIN calendars c ON c.pkid = ch.calendar_id
                WHERE ch.archived_at IS NULL AND c.archived_at IS NULL
                ORDER BY lower(c.name), lower(ch.name)"#
        )
        .fetch_all(conn)
        .await?;
        choices.insert(
            "channel_id",
            channels
                .into_iter()
                .map(|c| choice(c.pkid, c.label))
                .collect(),
        );
        Ok(choices)
    }

    async fn new_values(
        conn: &mut PgConnection,
        signed_in: &SignedIn,
    ) -> Result<HashMap<String, String>, sqlx::Error> {
        starting_now(conn, signed_in).await
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT ch.name AS channel, gr.name AS group_name, r.name AS role_name,
                      g.channel_id::text AS "channel_id!",
                      g.group_id::text AS "group_id!", g.role_id::text AS "role_id!",
                      to_char(g.starts_at AT TIME ZONE $2, $3) AS "starts_at!",
                      coalesce(to_char(g.ends_at AT TIME ZONE $2, $3), '') AS "ends_at!"
                 FROM channel_grants g
                 JOIN calendars c ON c.pkid = g.calendar_id AND c.archived_at IS NULL
                 JOIN channels ch ON ch.pkid = g.channel_id AND ch.archived_at IS NULL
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
            title: format!("{} as {} on {}", r.group_name, r.role_name, r.channel),
            values: HashMap::from([
                ("channel_id".into(), r.channel_id),
                ("group_id".into(), r.group_id),
                ("role_id".into(), r.role_id),
                ("starts_at".into(), r.starts_at),
                ("ends_at".into(), r.ends_at),
            ]),
        }))
    }

    /// The grant's calendar is the channel's, read from the channel.
    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar!(
            "INSERT INTO channel_grants (calendar_id, channel_id, group_id, role_id, starts_at, ends_at)
             SELECT ch.calendar_id, ch.pkid, $2, $3, $4, $5 FROM channels ch WHERE ch.pkid = $1
             RETURNING pkid",
            input.id("channel_id"),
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
            "UPDATE channel_grants g
                SET calendar_id = ch.calendar_id, channel_id = ch.pkid, group_id = $3,
                    role_id = $4, starts_at = $5, ends_at = $6
               FROM channels ch
              WHERE g.pkid = $1 AND ch.pkid = $2",
            id,
            input.id("channel_id"),
            input.id("group_id"),
            input.id("role_id"),
            input.time("starts_at"),
            input.time("ends_at"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    async fn archive(conn: &mut PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
        let done = sqlx::query!(
            "UPDATE channel_grants SET ends_at = now()
              WHERE pkid = $1 AND starts_at < now() AND (ends_at IS NULL OR ends_at > now())",
            id
        )
        .execute(conn)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    fn explain(constraint: &str) -> Option<&'static str> {
        Some(match constraint {
            "channel_grants_no_overlap" => {
                "That group already holds that role on that channel for some of that time."
            }
            "channel_grants_dates_ok" => "The end must be after the start.",
            _ => return None,
        })
    }
}
