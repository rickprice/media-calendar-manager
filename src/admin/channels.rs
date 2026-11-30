//! Channels: where videos go out, on one calendar. A channel is a primary (series release on it,
//! at clock times in its zone) or a follower of one primary, going live a fixed delay after it.
//! Only admins manage them; the database refuses chains and cross-calendar followers.

use std::collections::HashMap;

use sqlx::PgConnection;
use uuid::Uuid;

use super::choice;
use crate::planning::publications;
use crate::{
    access::Access,
    crud::{
        form::{Choice, Field, FieldKind, Input},
        list::{Column, Kind, ListDef},
        ListResource, Record, Resource,
    },
};

pub struct Channels;

static COLUMNS: [Column; 9] = [
    Column {
        key: "calendar",
        label: "Calendar",
        sql: "c.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "name",
        label: "Name",
        sql: "ch.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "platform",
        label: "Platform",
        sql: "p.label",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "follows",
        label: "Follows",
        sql: "coalesce(pc.name, '(primary)')",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "follow_delay",
        label: "Delay",
        sql: "ch.follow_delay::text",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "upload_lead",
        label: "Upload lead",
        sql: "ch.upload_lead::text",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "time_zone",
        label: "Time zone",
        sql: "tz.code",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "is_primary",
        label: "Primary",
        sql: "ch.is_primary",
        kind: Kind::Bool,
        shown: false,
    },
    Column {
        key: "url",
        label: "Link",
        sql: "ch.url",
        kind: Kind::Text,
        shown: false,
    },
];

static DEF: ListDef = ListDef {
    code: "channels",
    title: "Channels",
    from: "channels ch
           JOIN calendars c ON c.pkid = ch.calendar_id
           JOIN platforms p ON p.pkid = ch.platform_id
           JOIN time_zones tz ON tz.pkid = ch.time_zone_id
           LEFT JOIN channels pc ON pc.pkid = ch.follows_channel_id",
    id: "ch.pkid",
    live: Some("ch.archived_at IS NULL AND c.archived_at IS NULL"),
    columns: &COLUMNS,
    sort: &[("calendar", false), ("name", false)],
};

static FIELDS: [Field; 8] = [
    Field {
        name: "calendar_id",
        label: "Calendar",
        kind: FieldKind::Choice,
        required: true,
        help: "",
    },
    Field {
        name: "name",
        label: "Name",
        kind: FieldKind::Text(100),
        required: true,
        help: "",
    },
    Field {
        name: "platform_id",
        label: "Platform",
        kind: FieldKind::Choice,
        required: true,
        help: "",
    },
    Field {
        name: "url",
        label: "Link (optional)",
        kind: FieldKind::Text(300),
        required: false,
        help: "The channel's address, starting https://",
    },
    Field {
        name: "time_zone_id",
        label: "Time zone",
        kind: FieldKind::Choice,
        required: true,
        help: "A primary channel's releases are clock times in this zone.",
    },
    Field {
        name: "upload_lead",
        label: "Upload lead (optional)",
        kind: FieldKind::Duration,
        required: false,
        help: "How long before going live here the video must be uploaded, such as 2 days. Empty is none.",
    },
    Field {
        name: "follows_channel_id",
        label: "Follows (optional)",
        kind: FieldKind::Choice,
        required: false,
        help: "Leave empty for a primary channel. A follower gets every video of its primary's series.",
    },
    Field {
        name: "follow_delay",
        label: "Delay after the primary (optional)",
        kind: FieldKind::Duration,
        required: false,
        help: "Such as 1 day; empty is 0. Counted on the primary's clock, so 1 day keeps the clock time across daylight saving.",
    },
];

impl ListResource for Channels {
    const PATH: &'static str = "/admin/channels";
    const DEF: &'static ListDef = &DEF;

    fn can_view(access: &Access) -> bool {
        access.is_admin()
    }

    fn can_insert(access: &Access) -> bool {
        access.is_admin()
    }
}

/// The live calendars, for pickers.
pub async fn calendar_choices(conn: &mut PgConnection) -> Result<Vec<Choice>, sqlx::Error> {
    let rows = sqlx::query!(
        "SELECT pkid, name FROM calendars WHERE archived_at IS NULL ORDER BY lower(name)"
    )
    .fetch_all(conn)
    .await?;
    Ok(rows.into_iter().map(|r| choice(r.pkid, r.name)).collect())
}

impl Resource for Channels {
    const NOUN: &'static str = "channel";
    const FIELDS: &'static [Field] = &FIELDS;

    async fn choices(
        conn: &mut PgConnection,
        _access: &Access,
    ) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
        let calendars = calendar_choices(&mut *conn).await?;
        let platforms =
            sqlx::query!("SELECT pkid, label FROM platforms WHERE is_active ORDER BY sort_order")
                .fetch_all(&mut *conn)
                .await?;
        let zones = sqlx::query!("SELECT pkid, code FROM time_zones WHERE is_active ORDER BY code")
            .fetch_all(&mut *conn)
            .await?;
        let primaries = sqlx::query!(
            r#"SELECT ch.pkid, c.name || ': ' || ch.name AS "label!"
                 FROM channels ch JOIN calendars c ON c.pkid = ch.calendar_id
                WHERE ch.is_primary AND ch.archived_at IS NULL AND c.archived_at IS NULL
                ORDER BY lower(c.name), lower(ch.name)"#
        )
        .fetch_all(&mut *conn)
        .await?;
        Ok(HashMap::from([
            ("calendar_id", calendars),
            (
                "platform_id",
                platforms
                    .into_iter()
                    .map(|p| choice(p.pkid, p.label))
                    .collect(),
            ),
            (
                "time_zone_id",
                zones.into_iter().map(|z| choice(z.pkid, z.code)).collect(),
            ),
            (
                "follows_channel_id",
                primaries
                    .into_iter()
                    .map(|p| choice(p.pkid, p.label))
                    .collect(),
            ),
        ]))
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT name, calendar_id::text AS "calendar_id!", platform_id::text AS "platform_id!",
                      coalesce(url, '') AS "url!", time_zone_id::text AS "time_zone_id!",
                      CASE WHEN upload_lead = INTERVAL '0' THEN '' ELSE upload_lead::text END AS "upload_lead!",
                      coalesce(follows_channel_id::text, '') AS "follows_channel_id!",
                      coalesce(follow_delay::text, '') AS "follow_delay!"
                 FROM channels WHERE pkid = $1 AND archived_at IS NULL"#,
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.name.clone(),
            values: HashMap::from([
                ("calendar_id".into(), r.calendar_id),
                ("name".into(), r.name),
                ("platform_id".into(), r.platform_id),
                ("url".into(), r.url),
                ("time_zone_id".into(), r.time_zone_id),
                ("upload_lead".into(), r.upload_lead),
                ("follows_channel_id".into(), r.follows_channel_id),
                ("follow_delay".into(), r.follow_delay),
            ]),
        }))
    }

    /// A follower with no delay typed goes live with its primary (a delay of 0).
    /// A new follower gets a Draft for every video of its primary still to come.
    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        let id = sqlx::query_scalar!(
            "INSERT INTO channels (calendar_id, name, platform_id, url, time_zone_id, upload_lead,
                                   follows_channel_id, follow_delay)
             VALUES ($1, $2, $3, $4, $5, coalesce($6::text::interval, INTERVAL '0'), $7,
                     CASE WHEN $7::uuid IS NULL THEN $8::text::interval
                          ELSE coalesce($8::text::interval, INTERVAL '0') END)
             RETURNING pkid",
            input.id("calendar_id"),
            input.text("name"),
            input.id("platform_id"),
            input.opt_text("url"),
            input.id("time_zone_id"),
            input.opt_text("upload_lead"),
            input.id("follows_channel_id"),
            input.opt_text("follow_delay"),
        )
        .fetch_one(&mut *conn)
        .await?;
        publications::add_drafts_for_channel(conn, id).await?;
        Ok(id)
    }

    /// A follower moved to another primary gives up its Draft and Skipped publications of the
    /// old group's videos and gets Drafts for the new group's videos still to come. One already
    /// uploaded or live keeps the change refused.
    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        publications::clear_channel_for_move(
            &mut *conn,
            id,
            input.id("follows_channel_id").unwrap_or(id),
        )
        .await?;
        sqlx::query!(
            "UPDATE channels
                SET calendar_id = $2, name = $3, platform_id = $4, url = $5, time_zone_id = $6,
                    upload_lead = coalesce($7::text::interval, INTERVAL '0'),
                    follows_channel_id = $8,
                    follow_delay = CASE WHEN $8::uuid IS NULL THEN $9::text::interval
                                        ELSE coalesce($9::text::interval, INTERVAL '0') END
              WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.id("calendar_id"),
            input.text("name"),
            input.id("platform_id"),
            input.opt_text("url"),
            input.id("time_zone_id"),
            input.opt_text("upload_lead"),
            input.id("follows_channel_id"),
            input.opt_text("follow_delay"),
        )
        .execute(&mut *conn)
        .await?;
        publications::add_drafts_for_channel(conn, id).await?;
        Ok(())
    }

    async fn archive(conn: &mut PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
        let done = sqlx::query!(
            "UPDATE channels SET archived_at = now() WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .execute(conn)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    fn explain(constraint: &str) -> Option<&'static str> {
        explain(constraint)
    }
}

pub fn explain(constraint: &str) -> Option<&'static str> {
    Some(match constraint {
        "channels_name_unique" => "That calendar already has a channel with that name.",
        "channels_url_ok" => "The link must start with http:// or https:// and have no spaces.",
        "channels_upload_lead_ok" => "The upload lead can't be negative.",
        "channels_follow_delay_ok" => "The delay can't be negative.",
        "channels_follower_has_delay" => "A delay only makes sense on a channel that follows another.",
        "channels_not_own_follower" => "A channel can't follow itself.",
        "publications_channel_in_group" => {
            "This channel is already uploaded or live with a video of its primary, so it can't follow another primary."
        }
        "publications_channel_on_calendar" => {
            "This channel already has publications on its calendar, so it can't move to another calendar."
        }
        "channels_follows_a_primary" => {
            "A follower must follow a primary channel on its own calendar, and a channel that has followers can't become a follower."
        }
        "series_on_a_primary" => {
            "Series release on this channel, so it must stay a primary on its calendar."
        }
        _ => return None,
    })
}
