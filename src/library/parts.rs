//! The parts of templates, each a line on its template's page: a video template's rundown
//! (library segments in order), the assets it always uses, its milestones, kits and publishing
//! defaults, and the assets a library segment always uses. All live on their template's
//! calendar, under the Templates screen; the composite keys refuse a part from another
//! calendar.

use std::collections::HashMap;

use sqlx::{PgConnection, Postgres, QueryBuilder};
use uuid::Uuid;

use super::{
    channel_choices, segment_template_choices, segment_template_scope, template_scope,
    video_template_choices, SCREEN,
};
use crate::{
    access::{Access, Permission, Scope},
    crud::{
        form::{Choice, Field, FieldKind, Input},
        list::{Column, Kind, ListDef},
        macros::archive_row,
        write::Need,
        ListResource, Record, Resource,
    },
    gear::kits::kit_list_choices,
    planning::{assets::asset_choices, can_add, can_open, choice, viewable},
};

fn need(permission: Permission, scope: Scope) -> Need {
    Need::Screen(SCREEN, permission, scope)
}

fn explain(constraint: &str) -> Option<&'static str> {
    Some(match constraint {
        "video_template_segments_position_unique" => {
            "That template already has a segment at that position."
        }
        "video_template_segments_position_ok" => "Positions start at 1.",
        "video_template_assets_unique" => "That template already uses that asset.",
        "segment_template_assets_unique" => "That library segment already uses that asset.",
        "segment_template_assets_position_unique" => {
            "That library segment already has an asset at that place."
        }
        "segment_template_assets_position_ok" => "Places start at 1.",
        "milestone_templates_name_unique" => {
            "That template already has a milestone with that name."
        }
        "video_template_kits_unique" => "That template already brings that kit list.",
        "publication_templates_one_per_channel" => {
            "That template already has publishing defaults for that channel."
        }
        "video_template_assets_needed_before_ok"
        | "segment_template_assets_needed_before_ok"
        | "milestone_templates_before_finish_ok" => "It is due at or before the finish.",
        "publication_templates_title_ok" => "Leave the title empty to use the video's.",
        "publication_templates_tags_ok" => "Tags can't be empty.",
        "video_template_segments_template_on_calendar"
        | "video_template_segments_segment_on_calendar"
        | "video_template_assets_template_on_calendar"
        | "video_template_assets_asset_on_calendar"
        | "segment_template_assets_segment_on_calendar"
        | "segment_template_assets_asset_on_calendar"
        | "milestone_templates_template_on_calendar"
        | "video_template_kits_template_on_calendar"
        | "publication_templates_template_on_calendar"
        | "publication_templates_channel_on_calendar" => {
            "A template only uses segments, assets and channels from its own calendar."
        }
        _ => return None,
    })
}

const TEMPLATE_FIELD: Field = Field {
    name: "video_template_id",
    label: "Video template",
    kind: FieldKind::Choice,
    required: true,
    help: "",
};

const NEEDED_BEFORE: Field = Field {
    name: "needed_before",
    label: "Needed before the finish",
    kind: FieldKind::Duration,
    required: true,
    help: "How long before the video's finish the asset must be ready, such as 3 days. 0 is at the finish.",
};

const NOTES: Field = Field {
    name: "notes",
    label: "Notes (optional)",
    kind: FieldKind::Text(300),
    required: false,
    help: "",
};

/// The live parent template a new part points at, as a scope.
async fn parent_scope(
    conn: &mut PgConnection,
    input: &Input,
) -> Result<Option<Scope>, sqlx::Error> {
    template_scope(conn, input.id("video_template_id")).await
}

async fn templates(conn: &mut PgConnection, access: &Access) -> Result<Vec<Choice>, sqlx::Error> {
    video_template_choices(conn, &viewable(access, SCREEN)).await
}

// ===== Rundown =====

pub struct TemplateRundown;

static RUNDOWN_COLUMNS: [Column; 5] = [
    Column {
        key: "calendar",
        label: "Calendar",
        sql: "c.name",
        kind: Kind::Text,
        shown: false,
    },
    Column {
        key: "template",
        label: "Video template",
        sql: "t.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "position",
        label: "#",
        sql: "x.position",
        kind: Kind::Int,
        shown: true,
    },
    Column {
        key: "segment",
        label: "Library segment",
        sql: "g.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "seconds",
        label: "Seconds",
        sql: "g.planned_seconds",
        kind: Kind::Int,
        shown: true,
    },
];

static RUNDOWN_DEF: ListDef = ListDef {
    code: "video_template_segments",
    title: "Template rundown",
    from: "video_template_segments x
           JOIN video_templates t ON t.pkid = x.video_template_id
           JOIN segment_templates g ON g.pkid = x.segment_template_id
           JOIN calendars c ON c.pkid = x.calendar_id",
    id: "x.pkid",
    live: Some(
        "x.archived_at IS NULL AND t.archived_at IS NULL AND g.archived_at IS NULL
         AND c.archived_at IS NULL",
    ),
    columns: &RUNDOWN_COLUMNS,
    sort: &[("template", false), ("position", false)],
};

static RUNDOWN_FIELDS: [Field; 3] = [
    TEMPLATE_FIELD,
    Field {
        name: "segment_template_id",
        label: "Library segment",
        kind: FieldKind::Choice,
        required: true,
        help: "From the template's calendar's segment library.",
    },
    Field {
        name: "position",
        label: "Position",
        kind: FieldKind::Int,
        required: true,
        help: "1 is first.",
    },
];

impl ListResource for TemplateRundown {
    const PATH: &'static str = "/template-rundown";
    const DEF: &'static ListDef = &RUNDOWN_DEF;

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

impl Resource for TemplateRundown {
    const NOUN: &'static str = "rundown line";
    const FIELDS: &'static [Field] = &RUNDOWN_FIELDS;
    const ARCHIVE: Option<&'static str> = Some("Take it out of the rundown");

    fn need(permission: Permission, scope: Scope) -> Need {
        need(permission, scope)
    }

    async fn scope(conn: &mut PgConnection, id: Uuid) -> Result<Option<Scope>, sqlx::Error> {
        let parent = sqlx::query_scalar!(
            "SELECT video_template_id FROM video_template_segments
              WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .fetch_optional(&mut *conn)
        .await?;
        template_scope(conn, parent).await
    }

    async fn insert_scope(
        conn: &mut PgConnection,
        input: &Input,
    ) -> Result<Option<Scope>, sqlx::Error> {
        parent_scope(conn, input).await
    }

    async fn choices(
        conn: &mut PgConnection,
        access: &Access,
    ) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
        Ok(HashMap::from([
            ("video_template_id", templates(&mut *conn, access).await?),
            (
                "segment_template_id",
                segment_template_choices(conn, &viewable(access, SCREEN)).await?,
            ),
        ]))
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT t.name || ' #' || x.position || ': ' || g.name AS "heading!",
                      x.video_template_id::text AS "template!",
                      x.segment_template_id::text AS "segment!", x.position::text AS "position!"
                 FROM video_template_segments x
                 JOIN video_templates t ON t.pkid = x.video_template_id
                 JOIN segment_templates g ON g.pkid = x.segment_template_id
                WHERE x.pkid = $1 AND x.archived_at IS NULL"#,
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.heading,
            values: HashMap::from([
                ("video_template_id".into(), r.template),
                ("segment_template_id".into(), r.segment),
                ("position".into(), r.position),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar!(
            "INSERT INTO video_template_segments (calendar_id, video_template_id,
                                                  segment_template_id, position)
             SELECT t.calendar_id, t.pkid, $2, $3 FROM video_templates t WHERE t.pkid = $1
             RETURNING pkid",
            input.id("video_template_id"),
            input.id("segment_template_id"),
            input.int("position"),
        )
        .fetch_one(conn)
        .await
    }

    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE video_template_segments
                SET video_template_id = $2, segment_template_id = $3, position = $4
              WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.id("video_template_id"),
            input.id("segment_template_id"),
            input.int("position"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    archive_row!("video_template_segments");

    fn explain(constraint: &str) -> Option<&'static str> {
        explain(constraint)
    }
}

// ===== Assets a template always uses =====

pub struct TemplateAssets;

static ASSET_COLUMNS: [Column; 5] = [
    Column {
        key: "calendar",
        label: "Calendar",
        sql: "c.name",
        kind: Kind::Text,
        shown: false,
    },
    Column {
        key: "template",
        label: "Video template",
        sql: "t.name",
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
        key: "needed_before",
        label: "Before finish",
        sql: "x.needed_before::text",
        kind: Kind::Text,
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

static ASSET_DEF: ListDef = ListDef {
    code: "video_template_assets",
    title: "Template assets",
    from: "video_template_assets x
           JOIN video_templates t ON t.pkid = x.video_template_id
           JOIN assets a ON a.pkid = x.asset_id
           JOIN calendars c ON c.pkid = x.calendar_id",
    id: "x.pkid",
    live: Some(
        "x.archived_at IS NULL AND t.archived_at IS NULL AND a.archived_at IS NULL
         AND c.archived_at IS NULL",
    ),
    columns: &ASSET_COLUMNS,
    sort: &[("template", false), ("asset", false)],
};

static ASSET_FIELDS: [Field; 4] = [
    TEMPLATE_FIELD,
    Field {
        name: "asset_id",
        label: "Asset",
        kind: FieldKind::Choice,
        required: true,
        help: "From the template's calendar's library.",
    },
    NEEDED_BEFORE,
    NOTES,
];

impl ListResource for TemplateAssets {
    const PATH: &'static str = "/template-assets";
    const DEF: &'static ListDef = &ASSET_DEF;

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

impl Resource for TemplateAssets {
    const NOUN: &'static str = "asset the template uses";
    const FIELDS: &'static [Field] = &ASSET_FIELDS;
    const ARCHIVE: Option<&'static str> = Some("Stop using it");

    fn need(permission: Permission, scope: Scope) -> Need {
        need(permission, scope)
    }

    async fn scope(conn: &mut PgConnection, id: Uuid) -> Result<Option<Scope>, sqlx::Error> {
        let parent = sqlx::query_scalar!(
            "SELECT video_template_id FROM video_template_assets
              WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .fetch_optional(&mut *conn)
        .await?;
        template_scope(conn, parent).await
    }

    async fn insert_scope(
        conn: &mut PgConnection,
        input: &Input,
    ) -> Result<Option<Scope>, sqlx::Error> {
        parent_scope(conn, input).await
    }

    async fn choices(
        conn: &mut PgConnection,
        access: &Access,
    ) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
        Ok(HashMap::from([
            ("video_template_id", templates(&mut *conn, access).await?),
            (
                "asset_id",
                asset_choices(conn, &viewable(access, SCREEN)).await?,
            ),
        ]))
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT a.name || ' in ' || t.name AS "heading!",
                      x.video_template_id::text AS "template!", x.asset_id::text AS "asset!",
                      x.needed_before::text AS "needed_before!", x.notes
                 FROM video_template_assets x
                 JOIN video_templates t ON t.pkid = x.video_template_id
                 JOIN assets a ON a.pkid = x.asset_id
                WHERE x.pkid = $1 AND x.archived_at IS NULL"#,
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.heading,
            values: HashMap::from([
                ("video_template_id".into(), r.template),
                ("asset_id".into(), r.asset),
                ("needed_before".into(), r.needed_before),
                ("notes".into(), r.notes),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar!(
            "INSERT INTO video_template_assets (calendar_id, video_template_id, asset_id,
                                                needed_before, notes)
             SELECT t.calendar_id, t.pkid, $2, $3::text::interval, $4
               FROM video_templates t WHERE t.pkid = $1
             RETURNING pkid",
            input.id("video_template_id"),
            input.id("asset_id"),
            input.opt_text("needed_before"),
            input.text("notes"),
        )
        .fetch_one(conn)
        .await
    }

    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE video_template_assets
                SET video_template_id = $2, asset_id = $3, needed_before = $4::text::interval,
                    notes = $5
              WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.id("video_template_id"),
            input.id("asset_id"),
            input.opt_text("needed_before"),
            input.text("notes"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    archive_row!("video_template_assets");

    fn explain(constraint: &str) -> Option<&'static str> {
        explain(constraint)
    }
}

// ===== Assets a library segment always uses =====

pub struct SegmentTemplateAssets;

static SEGMENT_ASSET_COLUMNS: [Column; 6] = [
    Column {
        key: "calendar",
        label: "Calendar",
        sql: "c.name",
        kind: Kind::Text,
        shown: false,
    },
    Column {
        key: "segment",
        label: "Library segment",
        sql: "g.name",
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
        key: "needed_before",
        label: "Before finish",
        sql: "x.needed_before::text",
        kind: Kind::Text,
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

static SEGMENT_ASSET_DEF: ListDef = ListDef {
    code: "segment_template_assets",
    title: "Segment template assets",
    from: "segment_template_assets x
           JOIN segment_templates g ON g.pkid = x.segment_template_id
           JOIN assets a ON a.pkid = x.asset_id
           JOIN calendars c ON c.pkid = x.calendar_id",
    id: "x.pkid",
    live: Some(
        "x.archived_at IS NULL AND g.archived_at IS NULL AND a.archived_at IS NULL
         AND c.archived_at IS NULL",
    ),
    columns: &SEGMENT_ASSET_COLUMNS,
    sort: &[("segment", false), ("position", false)],
};

static SEGMENT_ASSET_FIELDS: [Field; 5] = [
    Field {
        name: "segment_template_id",
        label: "Library segment",
        kind: FieldKind::Choice,
        required: true,
        help: "",
    },
    Field {
        name: "asset_id",
        label: "Asset",
        kind: FieldKind::Choice,
        required: true,
        help: "From the segment's calendar's library.",
    },
    Field {
        name: "position",
        label: "Place in the segment",
        kind: FieldKind::Int,
        required: false,
        help: crate::planning::asset_uses::PLACE_HELP,
    },
    NEEDED_BEFORE,
    NOTES,
];

impl ListResource for SegmentTemplateAssets {
    const PATH: &'static str = "/segment-template-assets";
    const DEF: &'static ListDef = &SEGMENT_ASSET_DEF;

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

impl Resource for SegmentTemplateAssets {
    const NOUN: &'static str = "asset the library segment uses";
    const FIELDS: &'static [Field] = &SEGMENT_ASSET_FIELDS;
    const ARCHIVE: Option<&'static str> = Some("Stop using it");

    fn need(permission: Permission, scope: Scope) -> Need {
        need(permission, scope)
    }

    async fn scope(conn: &mut PgConnection, id: Uuid) -> Result<Option<Scope>, sqlx::Error> {
        let parent = sqlx::query_scalar!(
            "SELECT segment_template_id FROM segment_template_assets
              WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .fetch_optional(&mut *conn)
        .await?;
        segment_template_scope(conn, parent).await
    }

    async fn insert_scope(
        conn: &mut PgConnection,
        input: &Input,
    ) -> Result<Option<Scope>, sqlx::Error> {
        segment_template_scope(conn, input.id("segment_template_id")).await
    }

    async fn choices(
        conn: &mut PgConnection,
        access: &Access,
    ) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
        let calendars = viewable(access, SCREEN);
        Ok(HashMap::from([
            (
                "segment_template_id",
                segment_template_choices(&mut *conn, &calendars).await?,
            ),
            ("asset_id", asset_choices(conn, &calendars).await?),
        ]))
    }

    /// A new asset goes after the library segment's last one.
    async fn follow_on(
        conn: &mut PgConnection,
        values: &mut HashMap<String, String>,
    ) -> Result<(), sqlx::Error> {
        let Some(segment) = values
            .get("segment_template_id")
            .and_then(|v| v.parse::<Uuid>().ok())
        else {
            return Ok(());
        };
        if values.get("position").is_some_and(|p| !p.is_empty()) {
            return Ok(());
        }
        let next = sqlx::query_scalar!(
            r#"SELECT coalesce(max(position), 0) + 1 AS "next!"
                 FROM segment_template_assets
                WHERE segment_template_id = $1 AND archived_at IS NULL"#,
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
            r#"SELECT a.name || ' in ' || g.name AS "heading!",
                      x.position::text AS "position!",
                      x.segment_template_id::text AS "segment!", x.asset_id::text AS "asset!",
                      x.needed_before::text AS "needed_before!", x.notes
                 FROM segment_template_assets x
                 JOIN segment_templates g ON g.pkid = x.segment_template_id
                 JOIN assets a ON a.pkid = x.asset_id
                WHERE x.pkid = $1 AND x.archived_at IS NULL"#,
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.heading,
            values: HashMap::from([
                ("segment_template_id".into(), r.segment),
                ("asset_id".into(), r.asset),
                ("position".into(), r.position),
                ("needed_before".into(), r.needed_before),
                ("notes".into(), r.notes),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar!(
            "INSERT INTO segment_template_assets (calendar_id, segment_template_id, asset_id,
                                                  needed_before, notes, position)
             SELECT g.calendar_id, g.pkid, $2, $3::text::interval, $4,
                    coalesce($5, (SELECT coalesce(max(position), 0) + 1
                                    FROM segment_template_assets
                                   WHERE segment_template_id = g.pkid AND archived_at IS NULL))
               FROM segment_templates g WHERE g.pkid = $1
             RETURNING pkid",
            input.id("segment_template_id"),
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
            "UPDATE segment_template_assets
                SET segment_template_id = $2, asset_id = $3, needed_before = $4::text::interval,
                    notes = $5, position = coalesce($6, position)
              WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.id("segment_template_id"),
            input.id("asset_id"),
            input.opt_text("needed_before"),
            input.text("notes"),
            input.int("position"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    archive_row!("segment_template_assets");

    fn explain(constraint: &str) -> Option<&'static str> {
        explain(constraint)
    }
}

// ===== Milestones =====

pub struct TemplateMilestones;

static MILESTONE_COLUMNS: [Column; 4] = [
    Column {
        key: "calendar",
        label: "Calendar",
        sql: "c.name",
        kind: Kind::Text,
        shown: false,
    },
    Column {
        key: "template",
        label: "Video template",
        sql: "t.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "name",
        label: "Milestone",
        sql: "x.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "before_finish",
        label: "Before finish",
        sql: "x.before_finish::text",
        kind: Kind::Text,
        shown: true,
    },
];

static MILESTONE_DEF: ListDef = ListDef {
    code: "milestone_templates",
    title: "Template milestones",
    from: "milestone_templates x
           JOIN video_templates t ON t.pkid = x.video_template_id
           JOIN calendars c ON c.pkid = x.calendar_id",
    id: "x.pkid",
    live: Some("x.archived_at IS NULL AND t.archived_at IS NULL AND c.archived_at IS NULL"),
    columns: &MILESTONE_COLUMNS,
    sort: &[("template", false), ("name", false)],
};

static MILESTONE_FIELDS: [Field; 3] = [
    TEMPLATE_FIELD,
    Field {
        name: "name",
        label: "Milestone",
        kind: FieldKind::Text(200),
        required: true,
        help: "Such as Script locked, or Thumbnail ready.",
    },
    Field {
        name: "before_finish",
        label: "Due before the finish",
        kind: FieldKind::Duration,
        required: true,
        help: "How long before the video's finish it is due, such as 10 days. 0 is at the finish.",
    },
];

impl ListResource for TemplateMilestones {
    const PATH: &'static str = "/template-milestones";
    const DEF: &'static ListDef = &MILESTONE_DEF;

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

impl Resource for TemplateMilestones {
    const NOUN: &'static str = "template milestone";
    const FIELDS: &'static [Field] = &MILESTONE_FIELDS;

    fn need(permission: Permission, scope: Scope) -> Need {
        need(permission, scope)
    }

    async fn scope(conn: &mut PgConnection, id: Uuid) -> Result<Option<Scope>, sqlx::Error> {
        let parent = sqlx::query_scalar!(
            "SELECT video_template_id FROM milestone_templates WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .fetch_optional(&mut *conn)
        .await?;
        template_scope(conn, parent).await
    }

    async fn insert_scope(
        conn: &mut PgConnection,
        input: &Input,
    ) -> Result<Option<Scope>, sqlx::Error> {
        parent_scope(conn, input).await
    }

    async fn choices(
        conn: &mut PgConnection,
        access: &Access,
    ) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
        Ok(HashMap::from([(
            "video_template_id",
            templates(conn, access).await?,
        )]))
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT name, video_template_id::text AS "template!",
                      before_finish::text AS "before_finish!"
                 FROM milestone_templates WHERE pkid = $1 AND archived_at IS NULL"#,
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.name.clone(),
            values: HashMap::from([
                ("video_template_id".into(), r.template),
                ("name".into(), r.name),
                ("before_finish".into(), r.before_finish),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar!(
            "INSERT INTO milestone_templates (calendar_id, video_template_id, name, before_finish)
             SELECT t.calendar_id, t.pkid, $2, $3::text::interval
               FROM video_templates t WHERE t.pkid = $1
             RETURNING pkid",
            input.id("video_template_id"),
            input.text("name"),
            input.opt_text("before_finish"),
        )
        .fetch_one(conn)
        .await
    }

    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE milestone_templates
                SET video_template_id = $2, name = $3, before_finish = $4::text::interval
              WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.id("video_template_id"),
            input.text("name"),
            input.opt_text("before_finish"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    archive_row!("milestone_templates");

    fn explain(constraint: &str) -> Option<&'static str> {
        explain(constraint)
    }
}

// ===== Kits =====

pub struct TemplateKits;

static KIT_COLUMNS: [Column; 3] = [
    Column {
        key: "calendar",
        label: "Calendar",
        sql: "c.name",
        kind: Kind::Text,
        shown: false,
    },
    Column {
        key: "template",
        label: "Video template",
        sql: "t.name",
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
];

static KIT_DEF: ListDef = ListDef {
    code: "video_template_kits",
    title: "Template kits",
    from: "video_template_kits x
           JOIN video_templates t ON t.pkid = x.video_template_id
           JOIN package_templates p ON p.pkid = x.package_template_id
           JOIN calendars c ON c.pkid = x.calendar_id",
    id: "x.pkid",
    live: Some(
        "x.archived_at IS NULL AND t.archived_at IS NULL AND p.archived_at IS NULL
         AND c.archived_at IS NULL",
    ),
    columns: &KIT_COLUMNS,
    sort: &[("template", false), ("kit_list", false)],
};

static KIT_FIELDS: [Field; 2] = [
    TEMPLATE_FIELD,
    Field {
        name: "package_template_id",
        label: "Kit list",
        kind: FieldKind::Choice,
        required: true,
        help: "Each new video lists it as a kit its shoots need.",
    },
];

impl ListResource for TemplateKits {
    const PATH: &'static str = "/template-kits";
    const DEF: &'static ListDef = &KIT_DEF;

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

impl Resource for TemplateKits {
    const NOUN: &'static str = "kit the template brings";
    const FIELDS: &'static [Field] = &KIT_FIELDS;
    const ARCHIVE: Option<&'static str> = Some("Take it off the template");

    fn need(permission: Permission, scope: Scope) -> Need {
        need(permission, scope)
    }

    async fn scope(conn: &mut PgConnection, id: Uuid) -> Result<Option<Scope>, sqlx::Error> {
        let parent = sqlx::query_scalar!(
            "SELECT video_template_id FROM video_template_kits WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .fetch_optional(&mut *conn)
        .await?;
        template_scope(conn, parent).await
    }

    async fn insert_scope(
        conn: &mut PgConnection,
        input: &Input,
    ) -> Result<Option<Scope>, sqlx::Error> {
        parent_scope(conn, input).await
    }

    async fn choices(
        conn: &mut PgConnection,
        access: &Access,
    ) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
        Ok(HashMap::from([
            ("video_template_id", templates(&mut *conn, access).await?),
            ("package_template_id", kit_list_choices(conn).await?),
        ]))
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT p.name || ' for ' || t.name AS "heading!",
                      x.video_template_id::text AS "template!",
                      x.package_template_id::text AS "kit_list!"
                 FROM video_template_kits x
                 JOIN video_templates t ON t.pkid = x.video_template_id
                 JOIN package_templates p ON p.pkid = x.package_template_id
                WHERE x.pkid = $1 AND x.archived_at IS NULL"#,
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.heading,
            values: HashMap::from([
                ("video_template_id".into(), r.template),
                ("package_template_id".into(), r.kit_list),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar!(
            "INSERT INTO video_template_kits (calendar_id, video_template_id, package_template_id)
             SELECT t.calendar_id, t.pkid, $2 FROM video_templates t WHERE t.pkid = $1
             RETURNING pkid",
            input.id("video_template_id"),
            input.id("package_template_id"),
        )
        .fetch_one(conn)
        .await
    }

    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE video_template_kits SET video_template_id = $2, package_template_id = $3
              WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.id("video_template_id"),
            input.id("package_template_id"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    archive_row!("video_template_kits");

    fn explain(constraint: &str) -> Option<&'static str> {
        explain(constraint)
    }
}

// ===== Publishing defaults =====

pub struct PublishingDefaults;

static PUBLISHING_COLUMNS: [Column; 7] = [
    Column {
        key: "calendar",
        label: "Calendar",
        sql: "c.name",
        kind: Kind::Text,
        shown: false,
    },
    Column {
        key: "template",
        label: "Video template",
        sql: "t.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "channel",
        label: "Channel",
        sql: "ch.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "visibility",
        label: "Visibility",
        sql: "vis.label",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "is_premiere",
        label: "Premiere",
        sql: "x.is_premiere",
        kind: Kind::Bool,
        shown: true,
    },
    Column {
        key: "title",
        label: "Title",
        sql: "coalesce(x.title, '')",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "tags",
        label: "Tags",
        sql: "array_to_string(x.tags, ', ')",
        kind: Kind::Text,
        shown: false,
    },
];

static PUBLISHING_DEF: ListDef = ListDef {
    code: "publication_templates",
    title: "Publishing defaults",
    from: "publication_templates x
           JOIN video_templates t ON t.pkid = x.video_template_id
           JOIN channels ch ON ch.pkid = x.channel_id
           JOIN visibilities vis ON vis.pkid = x.visibility_id
           JOIN calendars c ON c.pkid = x.calendar_id",
    id: "x.pkid",
    live: Some(
        "x.archived_at IS NULL AND t.archived_at IS NULL AND ch.archived_at IS NULL
         AND c.archived_at IS NULL",
    ),
    columns: &PUBLISHING_COLUMNS,
    sort: &[("template", false), ("channel", false)],
};

static PUBLISHING_FIELDS: [Field; 7] = [
    TEMPLATE_FIELD,
    Field {
        name: "channel_id",
        label: "Channel",
        kind: FieldKind::Choice,
        required: true,
        help: "When a template lists any channel, new videos start Skipped on the channels it leaves out.",
    },
    Field {
        name: "visibility_id",
        label: "Visibility",
        kind: FieldKind::Choice,
        required: true,
        help: "",
    },
    Field {
        name: "is_premiere",
        label: "Premiere",
        kind: FieldKind::Bool,
        required: false,
        help: "",
    },
    Field {
        name: "title",
        label: "Title (optional)",
        kind: FieldKind::Text(200),
        required: false,
        help: "Empty uses the video's working title.",
    },
    Field {
        name: "description",
        label: "Description",
        kind: FieldKind::Markdown,
        required: false,
        help: "Markdown, such as the standard links-and-credits footer.",
    },
    Field {
        name: "tags",
        label: "Tags",
        kind: FieldKind::Text(500),
        required: false,
        help: "Separated by commas.",
    },
];

impl ListResource for PublishingDefaults {
    const PATH: &'static str = "/publishing-defaults";
    const DEF: &'static ListDef = &PUBLISHING_DEF;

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

impl Resource for PublishingDefaults {
    const NOUN: &'static str = "publishing default";
    const FIELDS: &'static [Field] = &PUBLISHING_FIELDS;

    fn need(permission: Permission, scope: Scope) -> Need {
        need(permission, scope)
    }

    async fn scope(conn: &mut PgConnection, id: Uuid) -> Result<Option<Scope>, sqlx::Error> {
        let parent = sqlx::query_scalar!(
            "SELECT video_template_id FROM publication_templates WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .fetch_optional(&mut *conn)
        .await?;
        template_scope(conn, parent).await
    }

    async fn insert_scope(
        conn: &mut PgConnection,
        input: &Input,
    ) -> Result<Option<Scope>, sqlx::Error> {
        parent_scope(conn, input).await
    }

    async fn choices(
        conn: &mut PgConnection,
        access: &Access,
    ) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
        let visibilities = sqlx::query!(
            "SELECT pkid, label FROM visibilities WHERE is_active ORDER BY sort_order"
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|v| choice(v.pkid, v.label))
        .collect();
        Ok(HashMap::from([
            ("video_template_id", templates(&mut *conn, access).await?),
            (
                "channel_id",
                channel_choices(conn, &viewable(access, SCREEN)).await?,
            ),
            ("visibility_id", visibilities),
        ]))
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT t.name || ' on ' || ch.name AS "heading!",
                      x.video_template_id::text AS "template!", x.channel_id::text AS "channel!",
                      x.visibility_id::text AS "visibility!", x.is_premiere,
                      coalesce(x.title, '') AS "title!", x.description,
                      array_to_string(x.tags, ', ') AS "tags!"
                 FROM publication_templates x
                 JOIN video_templates t ON t.pkid = x.video_template_id
                 JOIN channels ch ON ch.pkid = x.channel_id
                WHERE x.pkid = $1 AND x.archived_at IS NULL"#,
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.heading,
            values: HashMap::from([
                ("video_template_id".into(), r.template),
                ("channel_id".into(), r.channel),
                ("visibility_id".into(), r.visibility),
                ("is_premiere".into(), r.is_premiere.to_string()),
                ("title".into(), r.title),
                ("description".into(), r.description),
                ("tags".into(), r.tags),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar!(
            "INSERT INTO publication_templates (calendar_id, video_template_id, channel_id,
                                                visibility_id, is_premiere, title, description, tags)
             SELECT t.calendar_id, t.pkid, $2, $3, $4, $5, $6,
                    array_remove(regexp_split_to_array(btrim(coalesce($7, '')), '\\s*,\\s*'), '')
               FROM video_templates t WHERE t.pkid = $1
             RETURNING pkid",
            input.id("video_template_id"),
            input.id("channel_id"),
            input.id("visibility_id"),
            input.bool("is_premiere"),
            input.opt_text("title"),
            input.text("description"),
            input.opt_text("tags"),
        )
        .fetch_one(conn)
        .await
    }

    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE publication_templates
                SET video_template_id = $2, channel_id = $3, visibility_id = $4, is_premiere = $5,
                    title = $6, description = $7,
                    tags = array_remove(regexp_split_to_array(btrim(coalesce($8, '')), '\\s*,\\s*'), '')
              WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.id("video_template_id"),
            input.id("channel_id"),
            input.id("visibility_id"),
            input.bool("is_premiere"),
            input.opt_text("title"),
            input.text("description"),
            input.opt_text("tags"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    archive_row!("publication_templates");

    fn explain(constraint: &str) -> Option<&'static str> {
        explain(constraint)
    }
}
