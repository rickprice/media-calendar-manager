//! Signed talent releases: what each person booked on a shoot signed, so the video may show
//! them. A release row exists only once it is signed. They sit on the Releases screen with the
//! clearances, on the shoot's calendar, and join them in `video_releases`: while any is missing
//! or expired, none of the video's publications can be uploaded or go live.

use std::collections::HashMap;

use askama::Template;
use axum::{
    extract::{DefaultBodyLimit, Multipart, Path, Request, State},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
    Router,
};
use sqlx::{PgConnection, Postgres, QueryBuilder};
use tower_sessions::Session;
use uuid::Uuid;

use crate::{
    access::{Access, Calendars, Permission, Scope, Screen},
    admin::INPUT_TIME,
    audit::{self, RequestMeta},
    auth::SignedIn,
    crud::{
        self,
        form::{self, Choice, Field, FieldKind, FormView, Input},
        list::{Column, Kind, ListDef},
        write::{self, Need},
        ListResource, PageContext, Record, Resource,
    },
    csrf,
    error::{render, AppError},
    files,
    planning::{can_add, can_open, on, viewable},
    signed, uploads, AppState,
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
        label: "Link to the signed copy (optional)",
        kind: FieldKind::Text(1000),
        required: false,
        help: "A web link, if the signed copy is somewhere else. To keep it on the NAS, \
               upload it instead: from the booking's page when filing, or on the release's \
               page after.",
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
                      x.covers, coalesce(x.file_url, '') AS "file_url!",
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
            input.opt_text("file_url"),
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
            input.opt_text("file_url"),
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
            "talent_releases_has_copy" => {
                "A signed release needs its signed copy: upload it from the booking's page \
                 (File the signed release), or give a link."
            }
            _ => return None,
        })
    }

    async fn page(ctx: PageContext<'_>) -> Result<Response, AppError> {
        let mut conn = ctx.pool.acquire().await?;
        let r = sqlx::query!(
            "SELECT x.file_path, x.file_url, b.pkid AS booking_id, t.pkid AS talent_id,
                    t.name AS talent
               FROM talent_releases x
               JOIN appointment_talent b ON b.pkid = x.booking_id
               JOIN talent t ON t.pkid = b.talent_id
              WHERE x.pkid = $1",
            ctx.id
        )
        .fetch_one(&mut *conn)
        .await?;
        let copy = signed::copy_view(&mut conn, r.file_path, r.file_url).await?;
        let access = &ctx.signed_in.access;
        render(ReleasePage {
            title: ctx.record.title,
            path: Self::PATH,
            id: ctx.id,
            has_diagram: ctx.form.has_diagram(),
            form: ctx.form,
            notice: ctx.notice,
            csrf_token: ctx.csrf_token.to_string(),
            booking_id: r.booking_id,
            talent_id: r.talent_id,
            talent: r.talent,
            sees_talent: super::company(access, Screen::Talent, Permission::View),
            copy,
            can_upload: access.allows(SCREEN, Permission::Modify, ctx.scope),
            can_archive: access.allows(SCREEN, Permission::Delete, ctx.scope),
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

#[derive(Template)]
#[template(path = "shoots/talent_release.html")]
struct ReleasePage {
    title: String,
    path: &'static str,
    id: Uuid,
    form: FormView,
    has_diagram: bool,
    notice: Option<&'static str>,
    csrf_token: String,
    booking_id: Uuid,
    talent_id: Uuid,
    talent: String,
    /// Whether the person may open the talent list (contact details are personal data).
    sees_talent: bool,
    copy: signed::CopyView,
    can_upload: bool,
    can_archive: bool,
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            &format!("{}/{{id}}/file", TalentReleases::PATH),
            get(open_copy),
        )
        .route(
            &format!("{}/{{id}}/upload", TalentReleases::PATH),
            post(replace_copy).layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/talent-bookings/{id}/release",
            post(file_release).layer(DefaultBodyLimit::disable()),
        )
}

/// Sends a release's signed copy from the NAS, to anyone who may see the release.
async fn open_copy(
    State(state): State<AppState>,
    signed_in: SignedIn,
    Path(id): Path<Uuid>,
    request: Request,
) -> Result<Response, AppError> {
    let scope = crud::stored_scope::<TalentReleases>(&state.pool, id).await?;
    if !signed_in.access.allows(SCREEN, Permission::View, scope) {
        return Err(AppError::Forbidden);
    }
    let mut conn = state.pool.acquire().await?;
    let path = sqlx::query_scalar!("SELECT file_path FROM talent_releases WHERE pkid = $1", id)
        .fetch_one(&mut *conn)
        .await?
        .ok_or(AppError::NotFound)?;
    files::send(&mut conn, &path, request).await
}

/// Where a booking's signed copy goes: the person's folder (suggested now if they have none)
/// and a name from the shoot, such as `2026-12-03_sermon-studio-a_release`.
struct Placement {
    talent_id: Uuid,
    folder: String,
    name: String,
}

async fn placement(conn: &mut PgConnection, booking_id: Uuid) -> Result<Placement, sqlx::Error> {
    let r = sqlx::query!(
        r#"SELECT t.pkid AS talent_id,
                  coalesce(t.folder_path, talent_folder(t.pkid)) AS "folder!",
                  coalesce(substring(a.folder_path FROM '[^/]+$'),
                           to_char(a.starts_at AT TIME ZONE 'UTC', 'YYYY-MM-DD') || '_'
                             || folder_slug(a.name)) || '_release' AS "name!"
             FROM appointment_talent b
             JOIN talent t ON t.pkid = b.talent_id
             JOIN appointments a ON a.pkid = b.appointment_id
            WHERE b.pkid = $1"#,
        booking_id
    )
    .fetch_one(conn)
    .await?;
    Ok(Placement {
        talent_id: r.talent_id,
        folder: r.folder,
        name: r.name,
    })
}

/// Saves the person's folder when it was only suggested, in the same transaction as the file.
async fn keep_folder(
    conn: &mut PgConnection,
    talent_id: Uuid,
    folder: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE talent SET folder_path = $2 WHERE pkid = $1 AND folder_path IS NULL",
        talent_id,
        folder
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Files a signed release for a booking in one step, with its signed copy uploaded from the
/// phone or browser (a PDF, or a photo of the paper). Needs Insert on Releases there.
async fn file_release(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(booking_id): Path<Uuid>,
    form: Multipart,
) -> Result<Response, AppError> {
    use super::bookings::TalentBookings;
    let scope = crud::stored_scope::<TalentBookings>(&state.pool, booking_id).await?;
    if !signed_in.access.allows(SCREEN, Permission::Insert, scope) {
        return Err(AppError::Forbidden);
    }
    let refuse = |message: String| async {
        let token = csrf::token(&session).await?;
        crud::record_page::<TalentBookings>(
            &state.pool,
            &signed_in,
            &token,
            booking_id,
            None,
            Some(message),
        )
        .await
    };
    let mut conn = state.pool.acquire().await?;
    let Some(root) = files::root(&mut conn).await? else {
        return refuse(
            "No file root is set, so there is nowhere to keep the signed copy. An admin sets \
             it under Settings."
                .into(),
        )
        .await;
    };
    let received =
        match uploads::receive(form, &session, &root.path, signed::pdf_or_picture).await? {
            Ok(received) => received,
            Err(message) => return refuse(message).await,
        };
    let mut raw = received.fields.clone();
    raw.insert("booking_id".into(), booking_id.to_string());
    let choices = TalentReleases::choices(&mut conn, &signed_in.access).await?;
    let input = match form::read(
        &mut conn,
        &signed_in.user.time_zone,
        &FIELDS,
        &raw,
        &choices,
    )
    .await?
    {
        Ok(input) => input,
        Err(errors) => {
            let mut wrong: Vec<&str> = errors.keys().copied().collect();
            wrong.sort_unstable();
            return refuse(format!(
                "Nothing was filed. Check {}: what it covers and when it was signed are needed.",
                wrong.join(", ")
            ))
            .await;
        }
    };
    let place = placement(&mut conn, booking_id).await?;
    drop(conn);
    let name = format!("{}{}", place.name, received.extension());
    let path = match received.place(&root.path, &place.folder, &name).await? {
        Ok(path) => path,
        Err(message) => return refuse(message).await,
    };
    let saved = async {
        let mut tx = audit::begin(&state.pool, Some(signed_in.user.pkid), &meta).await?;
        keep_folder(&mut tx, place.talent_id, &place.folder).await?;
        let id = sqlx::query_scalar!(
            "INSERT INTO talent_releases (calendar_id, booking_id, covers, file_url, signed_at,
                                          expires_at, file_path)
             SELECT b.calendar_id, b.pkid, $2, $3, $4, $5, $6
               FROM appointment_talent b WHERE b.pkid = $1 AND b.archived_at IS NULL
             RETURNING pkid",
            booking_id,
            input.text("covers"),
            input.opt_text("file_url"),
            input.time("signed_at"),
            input.time("expires_at"),
            path,
        )
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok::<_, sqlx::Error>(id)
    }
    .await;
    match saved {
        Ok(id) => Ok(
            Redirect::to(&format!("{}/{id}?notice=uploaded", TalentReleases::PATH)).into_response(),
        ),
        Err(err) => {
            uploads::discard_new(&root.path, &path).await;
            match write::refusal_message(&err, TalentReleases::explain) {
                Some(message) => refuse(message).await,
                None => Err(err.into()),
            }
        }
    }
}

/// Uploads a new signed copy for a filed release (a better scan, or the paper one at last).
/// The old file stays on the NAS. Needs Modify on Releases there.
async fn replace_copy(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    form: Multipart,
) -> Result<Response, AppError> {
    let scope = crud::stored_scope::<TalentReleases>(&state.pool, id).await?;
    if !signed_in.access.allows(SCREEN, Permission::Modify, scope) {
        return Err(AppError::Forbidden);
    }
    let refuse = |message: String| async {
        let token = csrf::token(&session).await?;
        crud::record_page::<TalentReleases>(
            &state.pool,
            &signed_in,
            &token,
            id,
            None,
            Some(message),
        )
        .await
    };
    let mut conn = state.pool.acquire().await?;
    let Some(root) = files::root(&mut conn).await? else {
        return refuse(
            "No file root is set, so there is nowhere to keep the signed copy. An admin sets \
             it under Settings."
                .into(),
        )
        .await;
    };
    let booking_id =
        sqlx::query_scalar!("SELECT booking_id FROM talent_releases WHERE pkid = $1", id)
            .fetch_one(&mut *conn)
            .await?;
    let place = placement(&mut conn, booking_id).await?;
    drop(conn);
    let received =
        match uploads::receive(form, &session, &root.path, signed::pdf_or_picture).await? {
            Ok(received) => received,
            Err(message) => return refuse(message).await,
        };
    let name = format!("{}{}", place.name, received.extension());
    let path = match received.place(&root.path, &place.folder, &name).await? {
        Ok(path) => path,
        Err(message) => return refuse(message).await,
    };
    let saved = async {
        let mut tx = audit::begin(&state.pool, Some(signed_in.user.pkid), &meta).await?;
        keep_folder(&mut tx, place.talent_id, &place.folder).await?;
        let done = sqlx::query!(
            "UPDATE talent_releases SET file_path = $2 WHERE pkid = $1 AND archived_at IS NULL",
            id,
            path
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok::<_, sqlx::Error>(done.rows_affected() == 1)
    }
    .await;
    match saved {
        Ok(true) => Ok(
            Redirect::to(&format!("{}/{id}?notice=uploaded", TalentReleases::PATH)).into_response(),
        ),
        Ok(false) => {
            uploads::discard_new(&root.path, &path).await;
            Err(AppError::NotFound)
        }
        Err(err) => {
            uploads::discard_new(&root.path, &path).await;
            match write::refusal_message(&err, TalentReleases::explain) {
                Some(message) => refuse(message).await,
                None => Err(err.into()),
            }
        }
    }
}
