//! Signed releases that belong to a person or a place. A talent release is what someone on
//! camera signed; a location release is what a place's owner signed. Either covers every shoot
//! and video until it expires: a video needs one in force for everyone booked on its shoots and
//! everyone and everywhere in the footage it uses (`video_releases`), and while any is missing
//! or expired none of its publications can be uploaded or go live.
//!
//! Talent releases sit with the person on the company-wide Talent screen (personal data);
//! location releases with the place on the Locations screen. A form is filed in one step, with
//! its signed copy uploaded from a phone (a PDF or a photo of the paper) into the person's or
//! place's own paperwork folder on the NAS.

use std::collections::HashMap;

use askama::Template;
use axum::{
    extract::{DefaultBodyLimit, Multipart, Path, Request, State},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
    Router,
};
use sqlx::PgConnection;
use tower_sessions::Session;
use uuid::Uuid;

use super::company;
use crate::{
    access::{Access, Permission, Scope, Screen},
    admin::INPUT_TIME,
    audit::{self, RequestMeta},
    auth::SignedIn,
    crud::{
        self,
        form::{self, Adder, Choice, Field, FieldKind, FormView, Input},
        list::{Column, Kind, ListDef},
        write::{self, Need},
        ListResource, PageContext, Record, Resource,
    },
    csrf,
    error::{render, AppError},
    files,
    planning::choice,
    signed, uploads, AppState,
};

const NO_ROOT: &str = "No file root is set, so there is nowhere to keep the signed copy. An \
                       admin sets it under Settings.";

// ===== Talent releases =====

pub struct TalentReleases;

static TALENT_COLUMNS: [Column; 4] = [
    Column {
        key: "talent",
        label: "Person",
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
        key: "file_path",
        label: "Signed copy",
        sql: "coalesce(x.file_path, x.file_url)",
        kind: Kind::Text,
        shown: false,
    },
];

static TALENT_DEF: ListDef = ListDef {
    code: "talent_releases",
    title: "Signed talent releases",
    from: "talent_releases x JOIN talent t ON t.pkid = x.talent_id",
    id: "x.pkid",
    live: Some("x.archived_at IS NULL AND t.archived_at IS NULL"),
    columns: &TALENT_COLUMNS,
    sort: &[("talent", false), ("signed_at", true)],
};

static TALENT_FIELDS: [Field; 5] = [
    Field {
        name: "talent_id",
        label: "Person",
        kind: FieldKind::Choice,
        required: true,
        help: "Whoever signed. It covers them on every shoot and video until it expires.",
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
               upload it: from the person's page when filing, or on the release's page after.",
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
    const DEF: &'static ListDef = &TALENT_DEF;

    fn can_view(access: &Access) -> bool {
        company(access, Screen::Talent, Permission::View)
    }

    fn can_insert(access: &Access) -> bool {
        company(access, Screen::Talent, Permission::Insert)
    }
}

/// The live people on the talent list.
async fn talent_choices(conn: &mut PgConnection) -> Result<Vec<Choice>, sqlx::Error> {
    Ok(sqlx::query!(
        "SELECT pkid, name FROM talent WHERE archived_at IS NULL ORDER BY lower(name), created_at"
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|t| choice(t.pkid, t.name))
    .collect())
}

impl Resource for TalentReleases {
    const NOUN: &'static str = "signed talent release";
    const FIELDS: &'static [Field] = &TALENT_FIELDS;
    const ADDERS: &'static [Adder] = &[crate::shoots::company::ADD_TALENT];
    const ARCHIVE: Option<&'static str> = Some("Archive (replaced, or filed by mistake)");

    fn need(permission: Permission, scope: Scope) -> Need {
        Need::Screen(Screen::Talent, permission, scope)
    }

    async fn choices(
        conn: &mut PgConnection,
        _access: &Access,
    ) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
        Ok(HashMap::from([("talent_id", talent_choices(conn).await?)]))
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT t.name || ', signed ' || to_char(x.signed_at AT TIME ZONE $2, 'YYYY-MM-DD')
                        AS "heading!",
                      x.talent_id::text AS "talent_id!", x.covers,
                      coalesce(x.file_url, '') AS "file_url!",
                      to_char(x.signed_at AT TIME ZONE $2, $3) AS "signed_at!",
                      coalesce(to_char(x.expires_at AT TIME ZONE $2, $3), '') AS "expires_at!"
                 FROM talent_releases x JOIN talent t ON t.pkid = x.talent_id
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
                ("talent_id".into(), r.talent_id),
                ("covers".into(), r.covers),
                ("file_url".into(), r.file_url),
                ("signed_at".into(), r.signed_at),
                ("expires_at".into(), r.expires_at),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        insert_talent_release(conn, input, None).await
    }

    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE talent_releases
                SET talent_id = $2, covers = $3, file_url = $4, signed_at = $5, expires_at = $6
              WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.id("talent_id"),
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
            "talent_releases_expiry_after_signing" => "A release expires after it is signed.",
            "talent_releases_file_url_ok" => "Give a link or path to the signed copy.",
            "talent_releases_has_copy" => {
                "A signed release needs its signed copy: upload it from the person's page \
                 (File a signed release), or give a link."
            }
            _ => return None,
        })
    }

    async fn page(ctx: PageContext<'_>) -> Result<Response, AppError> {
        let mut conn = ctx.pool.acquire().await?;
        let r = sqlx::query!(
            "SELECT x.file_path, x.file_url, t.pkid AS talent_id, t.name AS talent
               FROM talent_releases x JOIN talent t ON t.pkid = x.talent_id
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
            list_title: "Signed talent releases",
            id: ctx.id,
            has_diagram: ctx.form.has_diagram(),
            form: ctx.form,
            notice: ctx.notice,
            csrf_token: ctx.csrf_token.to_string(),
            holder_link: format!("/talent/{}", r.talent_id),
            holder: r.talent,
            copy,
            can_upload: company(access, Screen::Talent, Permission::Modify),
            can_archive: company(access, Screen::Talent, Permission::Delete),
        })
    }

    crate::crud::macros::markdown_fields!("talent_releases", "covers");
}

async fn insert_talent_release(
    conn: &mut PgConnection,
    input: &Input,
    file_path: Option<&str>,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar!(
        "INSERT INTO talent_releases (talent_id, covers, file_url, signed_at, expires_at, file_path)
         VALUES ($1, $2, $3, $4, $5, $6)
         RETURNING pkid",
        input.id("talent_id"),
        input.text("covers"),
        input.opt_text("file_url"),
        input.time("signed_at"),
        input.time("expires_at"),
        file_path,
    )
    .fetch_one(conn)
    .await
}

// ===== Location releases =====

pub struct LocationReleases;

static LOCATION_COLUMNS: [Column; 5] = [
    Column {
        key: "location",
        label: "Location",
        sql: "l.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "holder",
        label: "Signed by",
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
        key: "file_path",
        label: "Signed copy",
        sql: "coalesce(x.file_path, x.file_url)",
        kind: Kind::Text,
        shown: false,
    },
];

static LOCATION_DEF: ListDef = ListDef {
    code: "location_releases",
    title: "Signed location releases",
    from: "location_releases x JOIN locations l ON l.pkid = x.location_id",
    id: "x.pkid",
    live: Some("x.archived_at IS NULL AND l.archived_at IS NULL"),
    columns: &LOCATION_COLUMNS,
    sort: &[("location", false), ("signed_at", true)],
};

static LOCATION_FIELDS: [Field; 6] = [
    Field {
        name: "location_id",
        label: "Location",
        kind: FieldKind::Choice,
        required: true,
        help: "It covers every shoot and video there until it expires.",
    },
    Field {
        name: "holder",
        label: "Signed by",
        kind: FieldKind::Text(200),
        required: true,
        help: "The owner or manager who granted it.",
    },
    Field {
        name: "covers",
        label: "What it covers",
        kind: FieldKind::Markdown,
        required: true,
        help: "Markdown: where, what may be shown, for how long.",
    },
    Field {
        name: "file_url",
        label: "Link to the signed copy (optional)",
        kind: FieldKind::Text(1000),
        required: false,
        help: "A web link, if the signed copy is somewhere else. To keep it on the NAS, \
               upload it: from the location's page when filing, or on the release's page after.",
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

impl ListResource for LocationReleases {
    const PATH: &'static str = "/location-releases";
    const DEF: &'static ListDef = &LOCATION_DEF;

    fn can_view(access: &Access) -> bool {
        company(access, Screen::Locations, Permission::View)
    }

    fn can_insert(access: &Access) -> bool {
        company(access, Screen::Locations, Permission::Insert)
    }
}

impl Resource for LocationReleases {
    const NOUN: &'static str = "signed location release";
    const FIELDS: &'static [Field] = &LOCATION_FIELDS;
    const ADDERS: &'static [Adder] = &[crate::shoots::company::ADD_LOCATION];
    const ARCHIVE: Option<&'static str> = Some("Archive (replaced, or filed by mistake)");

    fn need(permission: Permission, scope: Scope) -> Need {
        Need::Screen(Screen::Locations, permission, scope)
    }

    async fn choices(
        conn: &mut PgConnection,
        _access: &Access,
    ) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
        Ok(HashMap::from([(
            "location_id",
            company::location_choices(conn).await?,
        )]))
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT l.name || ', signed ' || to_char(x.signed_at AT TIME ZONE $2, 'YYYY-MM-DD')
                        AS "heading!",
                      x.location_id::text AS "location_id!", x.holder, x.covers,
                      coalesce(x.file_url, '') AS "file_url!",
                      to_char(x.signed_at AT TIME ZONE $2, $3) AS "signed_at!",
                      coalesce(to_char(x.expires_at AT TIME ZONE $2, $3), '') AS "expires_at!"
                 FROM location_releases x JOIN locations l ON l.pkid = x.location_id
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
                ("location_id".into(), r.location_id),
                ("holder".into(), r.holder),
                ("covers".into(), r.covers),
                ("file_url".into(), r.file_url),
                ("signed_at".into(), r.signed_at),
                ("expires_at".into(), r.expires_at),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        insert_location_release(conn, input, None).await
    }

    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE location_releases
                SET location_id = $2, holder = $3, covers = $4, file_url = $5, signed_at = $6,
                    expires_at = $7
              WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.id("location_id"),
            input.text("holder"),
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
            "UPDATE location_releases SET archived_at = now() WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .execute(conn)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    fn explain(constraint: &str) -> Option<&'static str> {
        Some(match constraint {
            "location_releases_expiry_after_signing" => "A release expires after it is signed.",
            "location_releases_file_url_ok" => "Give a link or path to the signed copy.",
            "location_releases_has_copy" => {
                "A signed release needs its signed copy: upload it from the location's page \
                 (File a signed release), or give a link."
            }
            _ => return None,
        })
    }

    async fn page(ctx: PageContext<'_>) -> Result<Response, AppError> {
        let mut conn = ctx.pool.acquire().await?;
        let r = sqlx::query!(
            "SELECT x.file_path, x.file_url, l.pkid AS location_id, l.name AS location
               FROM location_releases x JOIN locations l ON l.pkid = x.location_id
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
            list_title: "Signed location releases",
            id: ctx.id,
            has_diagram: ctx.form.has_diagram(),
            form: ctx.form,
            notice: ctx.notice,
            csrf_token: ctx.csrf_token.to_string(),
            holder_link: format!("/locations/{}", r.location_id),
            holder: r.location,
            copy,
            can_upload: company(access, Screen::Locations, Permission::Modify),
            can_archive: company(access, Screen::Locations, Permission::Delete),
        })
    }

    crate::crud::macros::markdown_fields!("location_releases", "covers");
}

async fn insert_location_release(
    conn: &mut PgConnection,
    input: &Input,
    file_path: Option<&str>,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar!(
        "INSERT INTO location_releases (location_id, holder, covers, file_url, signed_at,
                                        expires_at, file_path)
         VALUES ($1, $2, $3, $4, $5, $6, $7)
         RETURNING pkid",
        input.id("location_id"),
        input.text("holder"),
        input.text("covers"),
        input.opt_text("file_url"),
        input.time("signed_at"),
        input.time("expires_at"),
        file_path,
    )
    .fetch_one(conn)
    .await
}

#[derive(Template)]
#[template(path = "shoots/release.html")]
struct ReleasePage {
    title: String,
    path: &'static str,
    list_title: &'static str,
    id: Uuid,
    form: FormView,
    has_diagram: bool,
    notice: Option<&'static str>,
    csrf_token: String,
    /// The person's or the place's page, and its name.
    holder_link: String,
    holder: String,
    copy: signed::CopyView,
    can_upload: bool,
    can_archive: bool,
}

// ===== Filing and the signed copy =====

pub fn routes() -> Router<AppState> {
    let upload = || DefaultBodyLimit::disable();
    Router::new()
        .route("/talent-releases/{id}/file", get(open_talent_copy))
        .route("/location-releases/{id}/file", get(open_location_copy))
        .route(
            "/talent-releases/{id}/upload",
            post(replace_talent_copy).layer(upload()),
        )
        .route(
            "/location-releases/{id}/upload",
            post(replace_location_copy).layer(upload()),
        )
        .route(
            "/talent/{id}/release",
            post(file_for_person).layer(upload()),
        )
        .route(
            "/talent-bookings/{id}/release",
            post(file_for_booking).layer(upload()),
        )
        .route(
            "/locations/{id}/release",
            post(file_for_location).layer(upload()),
        )
}

async fn open_talent_copy(
    State(state): State<AppState>,
    signed_in: SignedIn,
    Path(id): Path<Uuid>,
    request: Request,
) -> Result<Response, AppError> {
    if !company(&signed_in.access, Screen::Talent, Permission::View) {
        return Err(AppError::Forbidden);
    }
    let mut conn = state.pool.acquire().await?;
    let path = sqlx::query_scalar!(
        "SELECT file_path FROM talent_releases WHERE pkid = $1 AND archived_at IS NULL",
        id
    )
    .fetch_optional(&mut *conn)
    .await?
    .flatten()
    .ok_or(AppError::NotFound)?;
    files::send(&mut conn, &path, request).await
}

async fn open_location_copy(
    State(state): State<AppState>,
    signed_in: SignedIn,
    Path(id): Path<Uuid>,
    request: Request,
) -> Result<Response, AppError> {
    if !company(&signed_in.access, Screen::Locations, Permission::View) {
        return Err(AppError::Forbidden);
    }
    let mut conn = state.pool.acquire().await?;
    let path = sqlx::query_scalar!(
        "SELECT file_path FROM location_releases WHERE pkid = $1 AND archived_at IS NULL",
        id
    )
    .fetch_optional(&mut *conn)
    .await?
    .flatten()
    .ok_or(AppError::NotFound)?;
    files::send(&mut conn, &path, request).await
}

/// The person's paperwork folder (named now if they have none), or None when they are gone.
async fn talent_folder(conn: &mut PgConnection, id: Uuid) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT coalesce(folder_path, talent_folder(pkid)) AS "folder!"
             FROM talent WHERE pkid = $1 AND archived_at IS NULL"#,
        id
    )
    .fetch_optional(conn)
    .await
}

async fn location_folder(conn: &mut PgConnection, id: Uuid) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT coalesce(folder_path, location_folder(pkid)) AS "folder!"
             FROM locations WHERE pkid = $1 AND archived_at IS NULL"#,
        id
    )
    .fetch_optional(conn)
    .await
}

/// Which kind of form a filing is for.
#[derive(Clone, Copy)]
enum Holder {
    Talent(Uuid),
    Location(Uuid),
}

/// Files a signed release with its uploaded copy, then shows it. `back` draws the page the
/// form was on again with a message. Needs Insert on the Talent or Locations screen.
async fn file(
    state: &AppState,
    signed_in: &SignedIn,
    session: &Session,
    meta: &RequestMeta,
    holder: Holder,
    form: Multipart,
    back: impl AsyncFnOnce(String) -> Result<Response, AppError>,
) -> Result<Response, AppError> {
    let screen = match holder {
        Holder::Talent(_) => Screen::Talent,
        Holder::Location(_) => Screen::Locations,
    };
    if !company(&signed_in.access, screen, Permission::Insert) {
        return Err(AppError::Forbidden);
    }
    let mut conn = state.pool.acquire().await?;
    let Some(root) = files::root(&mut conn).await? else {
        return back(NO_ROOT.into()).await;
    };
    let folder = match holder {
        Holder::Talent(id) => talent_folder(&mut conn, id).await?,
        Holder::Location(id) => location_folder(&mut conn, id).await?,
    }
    .ok_or(AppError::NotFound)?;
    drop(conn);
    let stem = signed::stem_for_today("release");
    let (path, mut raw) = match signed::take(form, session, &root.path, &folder, &stem).await? {
        Ok(got) => got,
        Err(message) => return back(message).await,
    };
    let mut conn = state.pool.acquire().await?;
    let (fields, choices): (&'static [Field], _) = match holder {
        Holder::Talent(id) => {
            raw.insert("talent_id".into(), id.to_string());
            (
                &TALENT_FIELDS[..],
                TalentReleases::choices(&mut conn, &signed_in.access).await?,
            )
        }
        Holder::Location(id) => {
            raw.insert("location_id".into(), id.to_string());
            (
                &LOCATION_FIELDS[..],
                LocationReleases::choices(&mut conn, &signed_in.access).await?,
            )
        }
    };
    let read = form::read(&mut conn, &signed_in.user.time_zone, fields, &raw, &choices).await?;
    drop(conn);
    let input = match read {
        Ok(input) => input,
        Err(errors) => {
            uploads::discard_new(&root.path, &path).await;
            let mut wrong: Vec<&str> = errors.keys().copied().collect();
            wrong.sort_unstable();
            return back(format!(
                "Nothing was filed. Check {}: what it covers and when it was signed are \
                 needed{}.",
                wrong.join(", "),
                match holder {
                    Holder::Location(_) => ", and who signed",
                    Holder::Talent(_) => "",
                }
            ))
            .await;
        }
    };
    let saved = async {
        let mut tx = audit::begin(&state.pool, Some(signed_in.user.pkid), meta).await?;
        let id = match holder {
            Holder::Talent(talent) => {
                sqlx::query!(
                    "UPDATE talent SET folder_path = $2 WHERE pkid = $1 AND folder_path IS NULL",
                    talent,
                    folder
                )
                .execute(&mut *tx)
                .await?;
                insert_talent_release(&mut tx, &input, Some(&path)).await?
            }
            Holder::Location(location) => {
                sqlx::query!(
                    "UPDATE locations SET folder_path = $2 WHERE pkid = $1 AND folder_path IS NULL",
                    location,
                    folder
                )
                .execute(&mut *tx)
                .await?;
                insert_location_release(&mut tx, &input, Some(&path)).await?
            }
        };
        tx.commit().await?;
        Ok::<_, sqlx::Error>(id)
    }
    .await;
    let (list, explain): (&str, fn(&str) -> Option<&'static str>) = match holder {
        Holder::Talent(_) => (TalentReleases::PATH, TalentReleases::explain),
        Holder::Location(_) => (LocationReleases::PATH, LocationReleases::explain),
    };
    match saved {
        Ok(id) => Ok(Redirect::to(&format!("{list}/{id}?notice=uploaded")).into_response()),
        Err(err) => {
            uploads::discard_new(&root.path, &path).await;
            match write::refusal_message(&err, explain) {
                Some(message) => back(message).await,
                None => Err(err.into()),
            }
        }
    }
}

async fn file_for_person(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    form: Multipart,
) -> Result<Response, AppError> {
    let back = async |message: String| {
        let token = csrf::token(&session).await?;
        crud::record_page::<company::Talent>(
            &state.pool,
            &signed_in,
            &token,
            id,
            None,
            Some(message),
        )
        .await
    };
    file(
        &state,
        &signed_in,
        &session,
        &meta,
        Holder::Talent(id),
        form,
        back,
    )
    .await
}

/// From a booking on a shoot: the release is the booked person's.
async fn file_for_booking(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(booking_id): Path<Uuid>,
    form: Multipart,
) -> Result<Response, AppError> {
    use super::bookings::TalentBookings;
    let scope = crud::stored_scope::<TalentBookings>(&state.pool, booking_id).await?;
    if !signed_in
        .access
        .allows(Screen::Appointments, Permission::View, scope)
    {
        return Err(AppError::Forbidden);
    }
    let talent = sqlx::query_scalar!(
        "SELECT talent_id FROM appointment_talent WHERE pkid = $1",
        booking_id
    )
    .fetch_one(&state.pool)
    .await?;
    let back = async |message: String| {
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
    file(
        &state,
        &signed_in,
        &session,
        &meta,
        Holder::Talent(talent),
        form,
        back,
    )
    .await
}

async fn file_for_location(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    form: Multipart,
) -> Result<Response, AppError> {
    let back = async |message: String| {
        let token = csrf::token(&session).await?;
        crud::record_page::<company::Locations>(
            &state.pool,
            &signed_in,
            &token,
            id,
            None,
            Some(message),
        )
        .await
    };
    file(
        &state,
        &signed_in,
        &session,
        &meta,
        Holder::Location(id),
        form,
        back,
    )
    .await
}

/// Uploads a new signed copy for a filed release (a better scan, or the paper one at last).
/// The old file stays on the NAS. Needs Modify on the Talent or Locations screen.
#[allow(clippy::too_many_arguments)]
async fn replace_copy(
    state: &AppState,
    signed_in: &SignedIn,
    session: &Session,
    meta: &RequestMeta,
    holder: Holder,
    release: Uuid,
    form: Multipart,
    back: impl AsyncFnOnce(String) -> Result<Response, AppError>,
) -> Result<Response, AppError> {
    let screen = match holder {
        Holder::Talent(_) => Screen::Talent,
        Holder::Location(_) => Screen::Locations,
    };
    if !company(&signed_in.access, screen, Permission::Modify) {
        return Err(AppError::Forbidden);
    }
    let mut conn = state.pool.acquire().await?;
    let Some(root) = files::root(&mut conn).await? else {
        return back(NO_ROOT.into()).await;
    };
    let folder = match holder {
        Holder::Talent(id) => talent_folder(&mut conn, id).await?,
        Holder::Location(id) => location_folder(&mut conn, id).await?,
    }
    .ok_or(AppError::NotFound)?;
    drop(conn);
    let stem = signed::stem_for_today("release");
    let path = match signed::take(form, session, &root.path, &folder, &stem).await? {
        Ok((path, _)) => path,
        Err(message) => return back(message).await,
    };
    let saved = async {
        let mut tx = audit::begin(&state.pool, Some(signed_in.user.pkid), meta).await?;
        let done = match holder {
            Holder::Talent(talent) => {
                sqlx::query!(
                    "UPDATE talent SET folder_path = $2 WHERE pkid = $1 AND folder_path IS NULL",
                    talent,
                    folder
                )
                .execute(&mut *tx)
                .await?;
                sqlx::query!(
                    "UPDATE talent_releases SET file_path = $2 WHERE pkid = $1 AND archived_at IS NULL",
                    release,
                    path
                )
                .execute(&mut *tx)
                .await?
            }
            Holder::Location(location) => {
                sqlx::query!(
                    "UPDATE locations SET folder_path = $2 WHERE pkid = $1 AND folder_path IS NULL",
                    location,
                    folder
                )
                .execute(&mut *tx)
                .await?;
                sqlx::query!(
                    "UPDATE location_releases SET file_path = $2
                      WHERE pkid = $1 AND archived_at IS NULL",
                    release,
                    path
                )
                .execute(&mut *tx)
                .await?
            }
        };
        tx.commit().await?;
        Ok::<_, sqlx::Error>(done.rows_affected() == 1)
    }
    .await;
    let list = match holder {
        Holder::Talent(_) => TalentReleases::PATH,
        Holder::Location(_) => LocationReleases::PATH,
    };
    match saved {
        Ok(true) => Ok(Redirect::to(&format!("{list}/{release}?notice=uploaded")).into_response()),
        Ok(false) => {
            uploads::discard_new(&root.path, &path).await;
            Err(AppError::NotFound)
        }
        Err(err) => {
            uploads::discard_new(&root.path, &path).await;
            Err(err.into())
        }
    }
}

async fn replace_talent_copy(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    form: Multipart,
) -> Result<Response, AppError> {
    let talent = sqlx::query_scalar!(
        "SELECT talent_id FROM talent_releases WHERE pkid = $1 AND archived_at IS NULL",
        id
    )
    .fetch_optional(&state.pool)
    .await?
    .ok_or(AppError::NotFound)?;
    let back = async |message: String| {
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
    replace_copy(
        &state,
        &signed_in,
        &session,
        &meta,
        Holder::Talent(talent),
        id,
        form,
        back,
    )
    .await
}

async fn replace_location_copy(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    form: Multipart,
) -> Result<Response, AppError> {
    let location = sqlx::query_scalar!(
        "SELECT location_id FROM location_releases WHERE pkid = $1 AND archived_at IS NULL",
        id
    )
    .fetch_optional(&state.pool)
    .await?
    .ok_or(AppError::NotFound)?;
    let back = async |message: String| {
        let token = csrf::token(&session).await?;
        crud::record_page::<LocationReleases>(
            &state.pool,
            &signed_in,
            &token,
            id,
            None,
            Some(message),
        )
        .await
    };
    replace_copy(
        &state,
        &signed_in,
        &session,
        &meta,
        Holder::Location(location),
        id,
        form,
        back,
    )
    .await
}

/// A filing form's default "Signed" time: now, in the viewer's zone, as the input wants it.
pub async fn now_local(conn: &mut PgConnection, zone: &str) -> Result<String, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT to_char(now() AT TIME ZONE $1, $2) AS "now!""#,
        zone,
        INPUT_TIME
    )
    .fetch_one(conn)
    .await
}
