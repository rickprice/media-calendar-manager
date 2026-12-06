//! Where assets are used: by a whole video (a thumbnail, captions) or by one segment (a B-roll
//! clip, a music bed). Two link tables, so no link has an optional segment. Each use says how
//! long before the video's finish the asset must be ready; the Assets screen governs both, on
//! the calendar the video and the asset share.

use std::collections::HashMap;

use sqlx::{PgConnection, Postgres, QueryBuilder};
use uuid::Uuid;

use super::{assets::asset_choices, can_add, can_open, on, video_choices, video_scope, viewable};
use crate::{
    access::{Access, Calendars, Permission, Scope, Screen},
    crud::{
        form::{Choice, Field, FieldKind, Input},
        list::{Column, Kind, ListDef},
        write::Need,
        ListResource, Record, Resource,
    },
};

const SCREEN: Screen = Screen::Assets;

pub(crate) const PLACE_HELP: &str =
    "1 is first; leave it empty to put it last. The starter Kdenlive project lays the segment's assets end to end on each track in this order.";

const NEEDED_BEFORE_HELP: &str =
    "How long before the video's finish the asset must be ready, such as 3 days. 0 is at the finish.";

fn explain(constraint: &str) -> Option<&'static str> {
    Some(match constraint {
        "video_assets_unique" => "That video already uses that asset.",
        "segment_assets_unique" => "That segment already uses that asset.",
        "video_assets_asset_on_calendar"
        | "video_assets_video_on_calendar"
        | "segment_assets_asset_on_calendar"
        | "segment_assets_segment_on_calendar" => {
            "A video only uses assets from its own calendar's library."
        }
        "video_assets_needed_before_ok" | "segment_assets_needed_before_ok" => {
            "An asset is needed at or before the finish."
        }
        "segment_assets_position_unique" => "That segment already has an asset at that place.",
        "segment_assets_position_ok" => "Places start at 1.",
        _ => return None,
    })
}

// ===== Assets used by a whole video =====

pub struct VideoAssets;

static VIDEO_COLUMNS: [Column; 7] = [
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
        key: "asset",
        label: "Asset",
        sql: "a.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "stage",
        label: "Asset stage",
        sql: "coalesce(u.label, ws.label)",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "needed_before",
        label: "Before finish",
        sql: "x.needed_before::text",
        kind: Kind::Text,
        shown: false,
    },
    Column {
        key: "needed_at",
        label: "Needed by",
        sql: "local_to_utc(v.finish_local - x.needed_before, v.zone)",
        kind: Kind::Time,
        shown: true,
    },
    Column {
        key: "notes",
        label: "Notes",
        sql: "x.notes",
        kind: Kind::Text,
        shown: true,
    },
];

static VIDEO_DEF: ListDef = ListDef {
    code: "video_assets",
    title: "Assets used by videos",
    from: "video_assets x
           JOIN planned_videos v ON v.pkid = x.video_id
           JOIN series s ON s.pkid = v.series_id
           JOIN assets a ON a.pkid = x.asset_id
           JOIN calendars c ON c.pkid = x.calendar_id
           JOIN workflow_state_usage u ON u.workflow_id = a.workflow_id AND u.state_id = a.state_id
           JOIN workflow_states ws ON ws.pkid = a.state_id",
    id: "x.pkid",
    live: Some(
        "x.archived_at IS NULL AND v.archived_at IS NULL AND s.archived_at IS NULL
         AND a.archived_at IS NULL AND c.archived_at IS NULL",
    ),
    columns: &VIDEO_COLUMNS,
    sort: &[("needed_at", false), ("video", false)],
};

static VIDEO_FIELDS: [Field; 4] = [
    Field {
        name: "video_id",
        label: "Video",
        kind: FieldKind::Choice,
        required: true,
        help: "",
    },
    Field {
        name: "asset_id",
        label: "Asset",
        kind: FieldKind::Choice,
        required: true,
        help: "From the video's calendar's library.",
    },
    Field {
        name: "needed_before",
        label: "Needed before the finish",
        kind: FieldKind::Duration,
        required: true,
        help: NEEDED_BEFORE_HELP,
    },
    Field {
        name: "notes",
        label: "Notes (optional)",
        kind: FieldKind::Text(300),
        required: false,
        help: "Such as YouTube thumbnail only.",
    },
];

impl ListResource for VideoAssets {
    const PATH: &'static str = "/video-assets";
    const DEF: &'static ListDef = &VIDEO_DEF;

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

impl Resource for VideoAssets {
    const NOUN: &'static str = "use of an asset";
    const FIELDS: &'static [Field] = &VIDEO_FIELDS;
    const ARCHIVE: Option<&'static str> = Some("Stop using it");

    fn need(permission: Permission, scope: Scope) -> Need {
        Need::Screen(SCREEN, permission, scope)
    }

    async fn scope(conn: &mut PgConnection, id: Uuid) -> Result<Option<Scope>, sqlx::Error> {
        let video = sqlx::query_scalar!(
            "SELECT video_id FROM video_assets WHERE pkid = $1 AND archived_at IS NULL",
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
        let calendars = viewable(access, SCREEN);
        Ok(HashMap::from([
            ("video_id", video_choices(&mut *conn, &calendars).await?),
            ("asset_id", asset_choices(conn, &calendars).await?),
        ]))
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT a.name || ' in ' || v.working_title AS "heading!",
                      x.video_id::text AS "video_id!", x.asset_id::text AS "asset_id!",
                      x.needed_before::text AS "needed_before!", x.notes
                 FROM video_assets x
                 JOIN videos v ON v.pkid = x.video_id
                 JOIN assets a ON a.pkid = x.asset_id
                WHERE x.pkid = $1 AND x.archived_at IS NULL"#,
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.heading,
            values: HashMap::from([
                ("video_id".into(), r.video_id),
                ("asset_id".into(), r.asset_id),
                ("needed_before".into(), r.needed_before),
                ("notes".into(), r.notes),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar!(
            "INSERT INTO video_assets (calendar_id, video_id, asset_id, needed_before, notes)
             SELECT v.calendar_id, v.pkid, $2, $3::text::interval, $4 FROM videos v WHERE v.pkid = $1
             RETURNING pkid",
            input.id("video_id"),
            input.id("asset_id"),
            input.opt_text("needed_before"),
            input.text("notes"),
        )
        .fetch_one(conn)
        .await
    }

    /// The calendar never changes here, so the database refuses a video or asset on another.
    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE video_assets
                SET video_id = $2, asset_id = $3, needed_before = $4::text::interval, notes = $5
              WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.id("video_id"),
            input.id("asset_id"),
            input.opt_text("needed_before"),
            input.text("notes"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    async fn archive(conn: &mut PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
        let done = sqlx::query!(
            "UPDATE video_assets SET archived_at = now() WHERE pkid = $1 AND archived_at IS NULL",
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

// ===== Assets used by one segment =====

pub struct SegmentAssets;

static SEGMENT_COLUMNS: [Column; 9] = [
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
        key: "segment",
        label: "Segment",
        sql: "g.position || '. ' || g.title",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "position",
        label: "Place",
        sql: "x.position",
        kind: Kind::Int,
        shown: true,
    },
    Column {
        key: "asset",
        label: "Asset",
        sql: "a.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "stage",
        label: "Asset stage",
        sql: "coalesce(u.label, ws.label)",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "needed_before",
        label: "Before finish",
        sql: "x.needed_before::text",
        kind: Kind::Text,
        shown: false,
    },
    Column {
        key: "needed_at",
        label: "Needed by",
        sql: "local_to_utc(v.finish_local - x.needed_before, v.zone)",
        kind: Kind::Time,
        shown: true,
    },
    Column {
        key: "notes",
        label: "Notes",
        sql: "x.notes",
        kind: Kind::Text,
        shown: true,
    },
];

static SEGMENT_DEF: ListDef = ListDef {
    code: "segment_assets",
    title: "Assets used by segments",
    from: "segment_assets x
           JOIN segments g ON g.pkid = x.segment_id
           JOIN planned_videos v ON v.pkid = g.video_id
           JOIN series s ON s.pkid = v.series_id
           JOIN assets a ON a.pkid = x.asset_id
           JOIN calendars c ON c.pkid = x.calendar_id
           JOIN workflow_state_usage u ON u.workflow_id = a.workflow_id AND u.state_id = a.state_id
           JOIN workflow_states ws ON ws.pkid = a.state_id",
    id: "x.pkid",
    live: Some(
        "x.archived_at IS NULL AND g.archived_at IS NULL AND v.archived_at IS NULL
         AND s.archived_at IS NULL AND a.archived_at IS NULL AND c.archived_at IS NULL",
    ),
    columns: &SEGMENT_COLUMNS,
    sort: &[
        ("needed_at", false),
        ("video", false),
        ("segment", false),
        ("position", false),
    ],
};

static SEGMENT_FIELDS: [Field; 5] = [
    Field {
        name: "segment_id",
        label: "Segment",
        kind: FieldKind::Choice,
        required: true,
        help: "",
    },
    Field {
        name: "asset_id",
        label: "Asset",
        kind: FieldKind::Choice,
        required: true,
        help: "From the video's calendar's library.",
    },
    Field {
        name: "position",
        label: "Place in the segment",
        kind: FieldKind::Int,
        required: false,
        help: PLACE_HELP,
    },
    Field {
        name: "needed_before",
        label: "Needed before the finish",
        kind: FieldKind::Duration,
        required: true,
        help: NEEDED_BEFORE_HELP,
    },
    Field {
        name: "notes",
        label: "Notes (optional)",
        kind: FieldKind::Text(300),
        required: false,
        help: "Such as only the first 10 seconds.",
    },
];

/// The calendar a live segment is on (its video, series and calendar live too).
async fn segment_scope(
    conn: &mut PgConnection,
    segment_id: Option<Uuid>,
) -> Result<Option<Scope>, sqlx::Error> {
    let Some(segment_id) = segment_id else {
        return Ok(None);
    };
    let video = sqlx::query_scalar!(
        "SELECT video_id FROM segments WHERE pkid = $1 AND archived_at IS NULL",
        segment_id
    )
    .fetch_optional(&mut *conn)
    .await?;
    video_scope(conn, video).await
}

/// The live segments of live videos on `calendars`.
async fn segment_choices(
    conn: &mut PgConnection,
    calendars: &Calendars,
) -> Result<Vec<Choice>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT g.pkid, g.calendar_id,
                  c.name || ': ' || v.working_title || ', ' || g.position || '. ' || g.title AS "label!"
             FROM segments g
             JOIN videos v ON v.pkid = g.video_id AND v.archived_at IS NULL
             JOIN series s ON s.pkid = v.series_id AND s.archived_at IS NULL
             JOIN calendars c ON c.pkid = g.calendar_id AND c.archived_at IS NULL
            WHERE g.archived_at IS NULL
            ORDER BY lower(c.name), v.release_local, g.position"#
    )
    .fetch_all(conn)
    .await?;
    Ok(on(
        calendars,
        rows.into_iter()
            .map(|r| (r.pkid, r.calendar_id, r.label))
            .collect(),
    ))
}

impl ListResource for SegmentAssets {
    const PATH: &'static str = "/segment-assets";
    const DEF: &'static ListDef = &SEGMENT_DEF;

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

impl Resource for SegmentAssets {
    const NOUN: &'static str = "use of an asset";
    const FIELDS: &'static [Field] = &SEGMENT_FIELDS;
    const ARCHIVE: Option<&'static str> = Some("Stop using it");

    fn need(permission: Permission, scope: Scope) -> Need {
        Need::Screen(SCREEN, permission, scope)
    }

    async fn scope(conn: &mut PgConnection, id: Uuid) -> Result<Option<Scope>, sqlx::Error> {
        let segment = sqlx::query_scalar!(
            "SELECT segment_id FROM segment_assets WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .fetch_optional(&mut *conn)
        .await?;
        segment_scope(conn, segment).await
    }

    async fn insert_scope(
        conn: &mut PgConnection,
        input: &Input,
    ) -> Result<Option<Scope>, sqlx::Error> {
        segment_scope(conn, input.id("segment_id")).await
    }

    async fn choices(
        conn: &mut PgConnection,
        access: &Access,
    ) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
        let calendars = viewable(access, SCREEN);
        Ok(HashMap::from([
            ("segment_id", segment_choices(&mut *conn, &calendars).await?),
            ("asset_id", asset_choices(conn, &calendars).await?),
        ]))
    }

    /// A new use goes after the segment's last one.
    async fn follow_on(
        conn: &mut PgConnection,
        values: &mut HashMap<String, String>,
    ) -> Result<(), sqlx::Error> {
        let Some(segment) = values
            .get("segment_id")
            .and_then(|v| v.parse::<Uuid>().ok())
        else {
            return Ok(());
        };
        if values.get("position").is_some_and(|p| !p.is_empty()) {
            return Ok(());
        }
        let next = sqlx::query_scalar!(
            r#"SELECT coalesce(max(position), 0) + 1 AS "next!"
                 FROM segment_assets WHERE segment_id = $1 AND archived_at IS NULL"#,
            segment
        )
        .fetch_one(conn)
        .await?;
        values.insert("position".into(), next.to_string());
        Ok(())
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT a.name || ' in ' || g.title AS "heading!",
                      x.position::text AS "position!",
                      x.segment_id::text AS "segment_id!", x.asset_id::text AS "asset_id!",
                      x.needed_before::text AS "needed_before!", x.notes
                 FROM segment_assets x
                 JOIN segments g ON g.pkid = x.segment_id
                 JOIN assets a ON a.pkid = x.asset_id
                WHERE x.pkid = $1 AND x.archived_at IS NULL"#,
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.heading,
            values: HashMap::from([
                ("segment_id".into(), r.segment_id),
                ("asset_id".into(), r.asset_id),
                ("position".into(), r.position),
                ("needed_before".into(), r.needed_before),
                ("notes".into(), r.notes),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar!(
            "INSERT INTO segment_assets (calendar_id, segment_id, asset_id, needed_before, notes,
                                         position)
             SELECT g.calendar_id, g.pkid, $2, $3::text::interval, $4,
                    coalesce($5, (SELECT coalesce(max(position), 0) + 1 FROM segment_assets
                                   WHERE segment_id = g.pkid AND archived_at IS NULL))
               FROM segments g WHERE g.pkid = $1
             RETURNING pkid",
            input.id("segment_id"),
            input.id("asset_id"),
            input.opt_text("needed_before"),
            input.text("notes"),
            input.int("position"),
        )
        .fetch_one(conn)
        .await
    }

    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE segment_assets
                SET segment_id = $2, asset_id = $3, needed_before = $4::text::interval, notes = $5,
                    position = coalesce($6, position)
              WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.id("segment_id"),
            input.id("asset_id"),
            input.opt_text("needed_before"),
            input.text("notes"),
            input.int("position"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    async fn archive(conn: &mut PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
        let done = sqlx::query!(
            "UPDATE segment_assets SET archived_at = now() WHERE pkid = $1 AND archived_at IS NULL",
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
