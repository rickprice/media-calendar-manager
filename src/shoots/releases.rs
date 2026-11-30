//! Signed talent releases: what each person booked on a shoot signed, so the video may show
//! them. A release row exists only once it is signed. They sit on the Releases screen with the
//! clearances, on the shoot's calendar, and join them in `video_releases`: while any is missing
//! or expired, none of the video's publications can be uploaded or go live.

use std::collections::HashMap;

use sqlx::{PgConnection, Postgres, QueryBuilder};
use uuid::Uuid;

use crate::{
    access::{Access, Calendars, Permission, Scope, Screen},
    admin::INPUT_TIME,
    crud::{
        form::{Choice, Field, FieldKind, Input},
        list::{Column, Kind, ListDef},
        write::Need,
        ListResource, Record, Resource,
    },
    planning::{can_add, can_open, on, viewable},
};

const SCREEN: Screen = Screen::Releases;

pub struct TalentReleases;

static COLUMNS: [Column; 8] = [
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
        key: "appointment",
        label: "Shoot",
        sql: "a.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "talent",
        label: "Talent",
        sql: "t.name",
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
    Column {
        key: "part",
        label: "Part",
        sql: "b.part",
        kind: Kind::Text,
        shown: false,
    },
];

static DEF: ListDef = ListDef {
    code: "talent_releases",
    title: "Signed talent releases",
    from: "talent_releases x
           JOIN appointment_talent b ON b.pkid = x.booking_id
           JOIN talent t ON t.pkid = b.talent_id
           JOIN appointments a ON a.pkid = b.appointment_id
           JOIN videos v ON v.pkid = a.video_id
           JOIN series s ON s.pkid = v.series_id
           JOIN calendars c ON c.pkid = x.calendar_id",
    id: "x.pkid",
    live: Some(
        "x.archived_at IS NULL AND b.archived_at IS NULL AND a.archived_at IS NULL
         AND v.archived_at IS NULL AND s.archived_at IS NULL AND c.archived_at IS NULL",
    ),
    columns: &COLUMNS,
    sort: &[("expires_at", false), ("video", false)],
};

static FIELDS: [Field; 5] = [
    Field {
        name: "booking_id",
        label: "Talent booked",
        kind: FieldKind::Choice,
        required: true,
        help: "One signed release per booking: to renew one, archive the old one first.",
    },
    Field {
        name: "covers",
        label: "What it covers",
        kind: FieldKind::Markdown,
        required: true,
        help: "Markdown: what was agreed: media, territory, term.",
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

impl ListResource for TalentReleases {
    const PATH: &'static str = "/talent-releases";
    const DEF: &'static ListDef = &DEF;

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

/// The calendar a live booking is on (its shoot, video, series and calendar live too).
async fn booking_scope(
    conn: &mut PgConnection,
    booking_id: Option<Uuid>,
) -> Result<Option<Scope>, sqlx::Error> {
    let Some(booking_id) = booking_id else {
        return Ok(None);
    };
    let appointment = sqlx::query_scalar!(
        "SELECT appointment_id FROM appointment_talent WHERE pkid = $1 AND archived_at IS NULL",
        booking_id
    )
    .fetch_optional(&mut *conn)
    .await?;
    super::appointment_scope(conn, appointment).await
}

/// The live talent bookings on live shoots on `calendars`.
async fn booking_choices(
    conn: &mut PgConnection,
    calendars: &Calendars,
) -> Result<Vec<Choice>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT b.pkid, b.calendar_id,
                  c.name || ': ' || v.working_title || ', ' || a.name || ', ' || t.name
                    || coalesce(' (' || b.part || ')', '') AS "label!"
             FROM appointment_talent b
             JOIN talent t ON t.pkid = b.talent_id
             JOIN appointments a ON a.pkid = b.appointment_id AND a.archived_at IS NULL
             JOIN videos v ON v.pkid = a.video_id AND v.archived_at IS NULL
             JOIN series s ON s.pkid = v.series_id AND s.archived_at IS NULL
             JOIN calendars c ON c.pkid = b.calendar_id AND c.archived_at IS NULL
            WHERE b.archived_at IS NULL
            ORDER BY lower(c.name), a.starts_at, lower(t.name)"#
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

impl Resource for TalentReleases {
    const NOUN: &'static str = "signed talent release";
    const FIELDS: &'static [Field] = &FIELDS;
    const ARCHIVE: Option<&'static str> = Some("Archive (to renew or replace it)");

    fn need(permission: Permission, scope: Scope) -> Need {
        Need::Screen(SCREEN, permission, scope)
    }

    async fn scope(conn: &mut PgConnection, id: Uuid) -> Result<Option<Scope>, sqlx::Error> {
        let booking = sqlx::query_scalar!(
            "SELECT booking_id FROM talent_releases WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .fetch_optional(&mut *conn)
        .await?;
        booking_scope(conn, booking).await
    }

    async fn insert_scope(
        conn: &mut PgConnection,
        input: &Input,
    ) -> Result<Option<Scope>, sqlx::Error> {
        booking_scope(conn, input.id("booking_id")).await
    }

    async fn choices(
        conn: &mut PgConnection,
        access: &Access,
    ) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
        Ok(HashMap::from([(
            "booking_id",
            booking_choices(conn, &viewable(access, SCREEN)).await?,
        )]))
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT t.name || ', ' || a.name AS "heading!", x.booking_id::text AS "booking_id!",
                      x.covers, x.file_url,
                      to_char(x.signed_at AT TIME ZONE $2, $3) AS "signed_at!",
                      coalesce(to_char(x.expires_at AT TIME ZONE $2, $3), '') AS "expires_at!"
                 FROM talent_releases x
                 JOIN appointment_talent b ON b.pkid = x.booking_id
                 JOIN talent t ON t.pkid = b.talent_id
                 JOIN appointments a ON a.pkid = b.appointment_id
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
                ("booking_id".into(), r.booking_id),
                ("covers".into(), r.covers),
                ("file_url".into(), r.file_url),
                ("signed_at".into(), r.signed_at),
                ("expires_at".into(), r.expires_at),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar!(
            "INSERT INTO talent_releases (calendar_id, booking_id, covers, file_url, signed_at,
                                          expires_at)
             SELECT b.calendar_id, b.pkid, $2, $3, $4, $5 FROM appointment_talent b WHERE b.pkid = $1
             RETURNING pkid",
            input.id("booking_id"),
            input.text("covers"),
            input.text("file_url"),
            input.time("signed_at"),
            input.time("expires_at"),
        )
        .fetch_one(conn)
        .await
    }

    /// The calendar never changes here, so the database refuses a booking on another calendar.
    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE talent_releases
                SET booking_id = $2, covers = $3, file_url = $4, signed_at = $5, expires_at = $6
              WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.id("booking_id"),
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
            "UPDATE talent_releases SET archived_at = now() WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .execute(conn)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    fn explain(constraint: &str) -> Option<&'static str> {
        Some(match constraint {
            "talent_releases_one_per_booking" => {
                "That booking already has a signed release. Archive it first to file a renewal."
            }
            "talent_releases_expiry_after_signing" => "A release expires after it is signed.",
            "talent_releases_booking_on_calendar" => {
                "A release can only move to a booking on its own calendar."
            }
            "talent_releases_file_url_ok" => "Give a link or path to the signed copy.",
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
            "SELECT covers FROM talent_releases WHERE pkid = $1 AND archived_at IS NULL FOR UPDATE",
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
                "UPDATE talent_releases SET covers = $2 WHERE pkid = $1",
                id,
                text
            )
            .execute(conn)
            .await?;
        }
        Ok(())
    }
}
