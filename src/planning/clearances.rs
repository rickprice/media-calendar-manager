//! Clearances: signed permission a video needs for what it shows or uses. A clearance need is
//! a deliverable of the video (a location release from a property owner, a content clearance
//! from a rights holder); it is met once its signed clearance is filed. Both are on the
//! Releases screen, on the video's calendar. While any need is missing or expired, none of the
//! video's publications can be uploaded or go live: the database refuses it
//! (`releases_in_hand`). Talent releases (`crate::shoots::releases`) join them there.

use std::collections::HashMap;

use askama::Template;
use axum::response::Response;
use sqlx::{PgConnection, Postgres, QueryBuilder};
use uuid::Uuid;

use super::{can_add, can_open, choice, on, video_choices, video_scope, viewable};
use crate::{
    access::{Access, Calendars, Permission, Scope, Screen},
    admin::{INPUT_TIME, SHOW_TIME},
    crud::{
        form::{Choice, Field, FieldKind, FormView, Input},
        list::{Column, Kind, ListDef},
        write::{self, Need},
        ListResource, PageContext, Record, Resource,
    },
    error::{render, AppError},
};

const SCREEN: Screen = Screen::Releases;

/// The status in words.
const STATUS_SQL: &str = "CASE r.status WHEN 'ok' THEN 'In hand' WHEN 'expired' THEN 'Expired'
                               ELSE 'Missing' END";

// ===== What a video needs =====

pub struct ClearanceNeeds;

static NEED_COLUMNS: [Column; 8] = [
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
        key: "kind",
        label: "Kind",
        sql: "k.label",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "name",
        label: "Clearance",
        sql: "n.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "status",
        label: "Status",
        sql: STATUS_SQL,
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "due_at",
        label: "Due",
        sql: "r.due_at",
        kind: Kind::Time,
        shown: true,
    },
    Column {
        key: "expires_at",
        label: "Expires",
        sql: "r.expires_at",
        kind: Kind::Time,
        shown: true,
    },
    Column {
        key: "signed_at",
        label: "Signed",
        sql: "r.signed_at",
        kind: Kind::Time,
        shown: false,
    },
];

static NEED_DEF: ListDef = ListDef {
    code: "clearance_needs",
    title: "Clearances needed",
    from: "clearance_needs n
           JOIN video_releases r ON r.need_id = n.pkid
           JOIN videos v ON v.pkid = n.video_id
           JOIN series s ON s.pkid = v.series_id
           JOIN calendars c ON c.pkid = n.calendar_id
           JOIN clearance_kinds k ON k.pkid = n.kind_id",
    id: "n.pkid",
    live: Some(
        "n.archived_at IS NULL AND v.archived_at IS NULL AND s.archived_at IS NULL
         AND c.archived_at IS NULL",
    ),
    columns: &NEED_COLUMNS,
    sort: &[("due_at", false), ("video", false)],
};

static NEED_FIELDS: [Field; 4] = [
    Field {
        name: "video_id",
        label: "Video",
        kind: FieldKind::Choice,
        required: true,
        help: "",
    },
    Field {
        name: "kind_id",
        label: "Kind",
        kind: FieldKind::Choice,
        required: true,
        help:
            "A location release from a property owner, or a content clearance from a rights holder.",
    },
    Field {
        name: "name",
        label: "What it is for",
        kind: FieldKind::Text(200),
        required: true,
        help: "Such as Cafe on King St, or Reading from chapter 1.",
    },
    Field {
        name: "notes",
        label: "Notes",
        kind: FieldKind::Markdown,
        required: false,
        help: "Markdown: who to ask, what was agreed so far.",
    },
];

impl ListResource for ClearanceNeeds {
    const PATH: &'static str = "/clearance-needs";
    const DEF: &'static ListDef = &NEED_DEF;

    fn can_view(access: &Access) -> bool {
        can_open(access, SCREEN)
    }

    fn can_insert(access: &Access) -> bool {
        can_add(access, SCREEN)
    }

    fn restrict(access: &Access, qb: &mut QueryBuilder<Postgres>) {
        viewable(access, SCREEN).restrict("n.calendar_id", qb);
    }
}

/// The calendar a live need is on (its video, series and calendar live too).
async fn need_scope(
    conn: &mut PgConnection,
    need_id: Option<Uuid>,
) -> Result<Option<Scope>, sqlx::Error> {
    let Some(need_id) = need_id else {
        return Ok(None);
    };
    let video = sqlx::query_scalar!(
        "SELECT video_id FROM clearance_needs WHERE pkid = $1 AND archived_at IS NULL",
        need_id
    )
    .fetch_optional(&mut *conn)
    .await?;
    video_scope(conn, video).await
}

/// The signed clearance filed for a need, as its page shows it.
struct Filed {
    pkid: Uuid,
    holder: String,
    signed: String,
    expires: String,
}

#[derive(Template)]
#[template(path = "planning/clearance_need.html")]
struct NeedPage {
    title: String,
    path: &'static str,
    id: Uuid,
    form: FormView,
    has_diagram: bool,
    notice: Option<&'static str>,
    csrf_token: String,
    video_id: Uuid,
    video: String,
    status: String,
    due: String,
    filed: Option<Filed>,
    can_file: bool,
    can_archive: bool,
    your_zone: String,
}

impl Resource for ClearanceNeeds {
    const NOUN: &'static str = "clearance needed";
    const FIELDS: &'static [Field] = &NEED_FIELDS;

    fn need(permission: Permission, scope: Scope) -> Need {
        Need::Screen(SCREEN, permission, scope)
    }

    async fn scope(conn: &mut PgConnection, id: Uuid) -> Result<Option<Scope>, sqlx::Error> {
        need_scope(conn, Some(id)).await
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
        let kinds = sqlx::query!(
            "SELECT pkid, label FROM clearance_kinds WHERE is_active ORDER BY sort_order"
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|k| choice(k.pkid, k.label))
        .collect();
        Ok(HashMap::from([
            (
                "video_id",
                video_choices(conn, &viewable(access, SCREEN)).await?,
            ),
            ("kind_id", kinds),
        ]))
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT name, video_id::text AS "video_id!", kind_id::text AS "kind_id!", notes
                 FROM clearance_needs WHERE pkid = $1 AND archived_at IS NULL"#,
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.name.clone(),
            values: HashMap::from([
                ("video_id".into(), r.video_id),
                ("kind_id".into(), r.kind_id),
                ("name".into(), r.name),
                ("notes".into(), r.notes),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar!(
            "INSERT INTO clearance_needs (calendar_id, video_id, kind_id, name, notes)
             SELECT v.calendar_id, v.pkid, $2, $3, $4 FROM videos v WHERE v.pkid = $1
             RETURNING pkid",
            input.id("video_id"),
            input.id("kind_id"),
            input.text("name"),
            input.text("notes"),
        )
        .fetch_one(conn)
        .await
    }

    /// The calendar never changes here, so the database refuses a video on another calendar.
    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE clearance_needs SET video_id = $2, kind_id = $3, name = $4, notes = $5
              WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.id("video_id"),
            input.id("kind_id"),
            input.text("name"),
            input.text("notes"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    /// No longer needed: it drops out of the video's releases and the publish check.
    async fn archive(conn: &mut PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
        let done = sqlx::query!(
            "UPDATE clearance_needs SET archived_at = now() WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .execute(conn)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    fn explain(constraint: &str) -> Option<&'static str> {
        Some(match constraint {
            "clearance_needs_name_unique" => "That video already lists a clearance with that name.",
            "clearance_needs_video_on_calendar" => {
                "A clearance can only move to a video on its own calendar."
            }
            _ => return None,
        })
    }

    async fn text(
        conn: &mut PgConnection,
        id: Uuid,
        field: &str,
    ) -> Result<Option<String>, sqlx::Error> {
        if field != "notes" {
            return Ok(None);
        }
        sqlx::query_scalar!(
            "SELECT notes FROM clearance_needs WHERE pkid = $1 AND archived_at IS NULL FOR UPDATE",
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
        if field == "notes" {
            sqlx::query!(
                "UPDATE clearance_needs SET notes = $2 WHERE pkid = $1",
                id,
                text
            )
            .execute(conn)
            .await?;
        }
        Ok(())
    }

    async fn page(ctx: PageContext<'_>) -> Result<Response, AppError> {
        let mut conn = ctx.pool.acquire().await?;
        let zone = ctx.signed_in.user.time_zone.as_str();
        let n = sqlx::query!(
            r#"SELECT n.video_id, v.working_title, r.status AS "status!",
                      to_char(r.due_at AT TIME ZONE $2, $3) AS "due!",
                      r.release_id, c.holder AS "holder?",
                      to_char(c.signed_at AT TIME ZONE $2, $3) AS "signed?",
                      coalesce(to_char(c.expires_at AT TIME ZONE $2, $3), 'never') AS "expires!"
                 FROM clearance_needs n
                 JOIN videos v ON v.pkid = n.video_id
                 JOIN video_releases r ON r.need_id = n.pkid
                 LEFT JOIN clearances c ON c.pkid = r.release_id
                WHERE n.pkid = $1"#,
            ctx.id,
            zone,
            SHOW_TIME
        )
        .fetch_one(&mut *conn)
        .await?;
        let access = &ctx.signed_in.access;
        render(NeedPage {
            title: ctx.record.title,
            path: Self::PATH,
            id: ctx.id,
            has_diagram: ctx.form.has_diagram(),
            form: ctx.form,
            notice: ctx.notice,
            csrf_token: ctx.csrf_token.to_string(),
            video_id: n.video_id,
            video: n.working_title,
            status: match n.status.as_str() {
                "ok" => "In hand",
                "expired" => "Expired",
                _ => "Missing: nothing signed yet",
            }
            .to_string(),
            due: n.due,
            filed: n.release_id.map(|pkid| Filed {
                pkid,
                holder: n.holder.unwrap_or_default(),
                signed: n.signed.unwrap_or_default(),
                expires: n.expires,
            }),
            can_file: write::allowed(access, Need::Screen(SCREEN, Permission::Insert, ctx.scope)),
            can_archive: write::allowed(
                access,
                Need::Screen(SCREEN, Permission::Delete, ctx.scope),
            ),
            your_zone: zone.to_string(),
        })
    }
}

// ===== The signed clearances =====

pub struct Clearances;

static CLEARANCE_COLUMNS: [Column; 7] = [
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
        key: "need",
        label: "Clearance",
        sql: "n.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "holder",
        label: "Granted by",
        sql: "x.holder",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "signed_at",
        label: "Signed",
        sql: "x.signed_at",
        kind: Kind::Time,
        shown: true,
    },
    Column {
        key: "expires_at",
        label: "Expires",
        sql: "x.expires_at",
        kind: Kind::Time,
        shown: true,
    },
    Column {
        key: "file_url",
        label: "Signed copy",
        sql: "x.file_url",
        kind: Kind::Text,
        shown: false,
    },
];

static CLEARANCE_DEF: ListDef = ListDef {
    code: "clearances",
    title: "Signed clearances",
    from: "clearances x
           JOIN clearance_needs n ON n.pkid = x.need_id
           JOIN videos v ON v.pkid = n.video_id
           JOIN series s ON s.pkid = v.series_id
           JOIN calendars c ON c.pkid = x.calendar_id",
    id: "x.pkid",
    live: Some(
        "x.archived_at IS NULL AND n.archived_at IS NULL AND v.archived_at IS NULL
         AND s.archived_at IS NULL AND c.archived_at IS NULL",
    ),
    columns: &CLEARANCE_COLUMNS,
    sort: &[("expires_at", false), ("video", false)],
};

static CLEARANCE_FIELDS: [Field; 6] = [
    Field {
        name: "need_id",
        label: "Clearance needed",
        kind: FieldKind::Choice,
        required: true,
        help: "One signed clearance per need: to renew one, archive the old one first.",
    },
    Field {
        name: "holder",
        label: "Granted by",
        kind: FieldKind::Text(200),
        required: true,
        help: "The property owner, publisher or estate that signed.",
    },
    Field {
        name: "covers",
        label: "What it covers",
        kind: FieldKind::Markdown,
        required: true,
        help: "Markdown: what may be used, where and for how long.",
    },
    Field {
        name: "file_url",
        label: "Signed copy",
        kind: FieldKind::Text(1000),
        required: true,
        help: "A link or path to the signed file. The app keeps no files.",
    },
    Field {
        name: "signed_at",
        label: "Signed",
        kind: FieldKind::Time,
        required: true,
        help: "",
    },
    Field {
        name: "expires_at",
        label: "Expires (optional)",
        kind: FieldKind::Time,
        required: false,
        help: "Empty: never.",
    },
];

/// The live clearance needs of live videos on `calendars`.
async fn need_choices(
    conn: &mut PgConnection,
    calendars: &Calendars,
) -> Result<Vec<Choice>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT n.pkid, n.calendar_id, c.name || ': ' || v.working_title || ', ' || n.name AS "label!"
             FROM clearance_needs n
             JOIN videos v ON v.pkid = n.video_id AND v.archived_at IS NULL
             JOIN series s ON s.pkid = v.series_id AND s.archived_at IS NULL
             JOIN calendars c ON c.pkid = n.calendar_id AND c.archived_at IS NULL
            WHERE n.archived_at IS NULL
            ORDER BY lower(c.name), v.release_local, lower(n.name)"#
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

impl ListResource for Clearances {
    const PATH: &'static str = "/clearances";
    const DEF: &'static ListDef = &CLEARANCE_DEF;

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

impl Resource for Clearances {
    const NOUN: &'static str = "signed clearance";
    const FIELDS: &'static [Field] = &CLEARANCE_FIELDS;
    const ARCHIVE: Option<&'static str> = Some("Archive (to renew or replace it)");

    fn need(permission: Permission, scope: Scope) -> Need {
        Need::Screen(SCREEN, permission, scope)
    }

    async fn scope(conn: &mut PgConnection, id: Uuid) -> Result<Option<Scope>, sqlx::Error> {
        let need = sqlx::query_scalar!(
            "SELECT need_id FROM clearances WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .fetch_optional(&mut *conn)
        .await?;
        need_scope(conn, need).await
    }

    async fn insert_scope(
        conn: &mut PgConnection,
        input: &Input,
    ) -> Result<Option<Scope>, sqlx::Error> {
        need_scope(conn, input.id("need_id")).await
    }

    async fn choices(
        conn: &mut PgConnection,
        access: &Access,
    ) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
        Ok(HashMap::from([(
            "need_id",
            need_choices(conn, &viewable(access, SCREEN)).await?,
        )]))
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT n.name || ': ' || x.holder AS "heading!", x.need_id::text AS "need_id!",
                      x.holder, x.covers, x.file_url,
                      to_char(x.signed_at AT TIME ZONE $2, $3) AS "signed_at!",
                      coalesce(to_char(x.expires_at AT TIME ZONE $2, $3), '') AS "expires_at!"
                 FROM clearances x JOIN clearance_needs n ON n.pkid = x.need_id
                WHERE x.pkid = $1 AND x.archived_at IS NULL"#,
            id,
            zone,
            INPUT_TIME
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.heading,
            values: HashMap::from([
                ("need_id".into(), r.need_id),
                ("holder".into(), r.holder),
                ("covers".into(), r.covers),
                ("file_url".into(), r.file_url),
                ("signed_at".into(), r.signed_at),
                ("expires_at".into(), r.expires_at),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar!(
            "INSERT INTO clearances (calendar_id, need_id, holder, covers, file_url, signed_at,
                                     expires_at)
             SELECT n.calendar_id, n.pkid, $2, $3, $4, $5, $6 FROM clearance_needs n WHERE n.pkid = $1
             RETURNING pkid",
            input.id("need_id"),
            input.text("holder"),
            input.text("covers"),
            input.text("file_url"),
            input.time("signed_at"),
            input.time("expires_at"),
        )
        .fetch_one(conn)
        .await
    }

    /// The calendar never changes here, so the database refuses a need on another calendar.
    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE clearances
                SET need_id = $2, holder = $3, covers = $4, file_url = $5, signed_at = $6,
                    expires_at = $7
              WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.id("need_id"),
            input.text("holder"),
            input.text("covers"),
            input.text("file_url"),
            input.time("signed_at"),
            input.time("expires_at"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    async fn archive(conn: &mut PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
        let done = sqlx::query!(
            "UPDATE clearances SET archived_at = now() WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .execute(conn)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    fn explain(constraint: &str) -> Option<&'static str> {
        Some(match constraint {
            "clearances_one_per_need" => {
                "That need already has a signed clearance. Archive it first to file a renewal."
            }
            "clearances_expiry_after_signing" => "A clearance expires after it is signed.",
            "clearances_need_on_calendar" => {
                "A clearance can only move to a need on its own calendar."
            }
            _ => return None,
        })
    }

    async fn text(
        conn: &mut PgConnection,
        id: Uuid,
        field: &str,
    ) -> Result<Option<String>, sqlx::Error> {
        if field != "covers" {
            return Ok(None);
        }
        sqlx::query_scalar!(
            "SELECT covers FROM clearances WHERE pkid = $1 AND archived_at IS NULL FOR UPDATE",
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
        if field == "covers" {
            sqlx::query!(
                "UPDATE clearances SET covers = $2 WHERE pkid = $1",
                id,
                text
            )
            .execute(conn)
            .await?;
        }
        Ok(())
    }
}
