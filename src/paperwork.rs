//! Scanned paperwork filed by its label (docs/nas-layout.md, "Scanned paperwork").
//!
//! **Labels.** Every paperwork label is a field-label label: a QR code whose id is a number
//! from `paperwork_labels` and whose extra field `paperwork` says its kind, so it is never
//! taken for a shoot's slate. There are three kinds:
//! - a **talent release form**, printed from the person's page with what it covers and for how
//!   long (Insert on Talent);
//! - a **location release form**, the same from the place's page, naming who will sign
//!   (Insert on Locations);
//! - a **folder label**, a cover sheet that names a folder on the NAS, for any other paperwork
//!   (admins keep them under Admin > Paperwork folders).
//!
//! **Filing.** A scanner saves its PDFs (or a phone its photos) in `_company/paperwork/inbox/`.
//! After every look for new files, the server reads each new one once, looking for a label
//! from the last page back (`field_label::pdf`), and files it by itself: a signed release form
//! moves into the person's or the place's paperwork folder as `<day>_release.pdf` and becomes
//! their signed release, dated when it was scanned; a folder label's PDF moves into its folder.
//! Anything it can't file stays in the inbox, and the Scanned paperwork page says why. PDFs are
//! rendered in pure Rust (field-label's `pdf` feature, hayro): nothing to install.

use std::{
    collections::{BTreeMap, HashMap},
    path::{Path as FsPath, PathBuf},
};

use askama::Template;
use axum::{
    extract::{Path, Query, State},
    http::header,
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
    Form, Router,
};
use chrono::{DateTime, SecondsFormat, SubsecRound, Utc};
use field_label::LabelPayload;
use serde::Deserialize;
use sqlx::{PgConnection, PgPool};
use tokio::sync::Semaphore;
use tower_sessions::Session;
use uuid::Uuid;

use crate::{
    access::{Access, Permission, Screen},
    admin::SHOW_TIME,
    audit::RequestMeta,
    auth::SignedIn,
    crud::{
        form::{Choice, Field, FieldKind, FormView, Input},
        list::{Column, Kind as ColumnKind, ListDef},
        write::{self, Need},
        ListResource, PageContext, Record, Resource,
    },
    csrf,
    error::{render, AppError},
    files, found_files,
    markdown::markdown,
    release_forms::{self, Values, Wording},
    shoots::{appointment_scope, company},
    uploads, AppState,
};

/// Where scans arrive, below the file root.
pub const INBOX: &str = "_company/paperwork/inbox";

/// The extra field that marks a label as paperwork, holding its kind.
pub const MARK: &str = "paperwork";

/// What the server reads besides PDFs: a photo of the paper from a phone.
const PHOTOS: [&str; 3] = ["jpg", "jpeg", "png"];

/// A scan this new may still be being written; it waits for the next look.
const SETTLE_SECONDS: i64 = 60;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/talent/{id}/release-form", post(print_talent_form))
        .route("/locations/{id}/release-form", post(print_location_form))
        .route("/paperwork", get(scans_page))
        .route("/paperwork/look", post(look_now))
        .route("/paperwork/{number}", get(label_page))
        .route("/paperwork/{number}/label.svg", get(label_svg))
}

// ===== Labels =====

/// The kind of thing a paperwork label names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    TalentRelease,
    LocationRelease,
    Folder,
}

impl Kind {
    pub fn code(self) -> &'static str {
        match self {
            Kind::TalentRelease => "talent_release",
            Kind::LocationRelease => "location_release",
            Kind::Folder => "folder",
        }
    }

    pub fn parse(code: &str) -> Option<Kind> {
        [Kind::TalentRelease, Kind::LocationRelease, Kind::Folder]
            .into_iter()
            .find(|k| k.code() == code)
    }

    fn title(self) -> &'static str {
        match self {
            Kind::TalentRelease => "Talent release",
            Kind::LocationRelease => "Location release",
            Kind::Folder => "Paperwork",
        }
    }
}

/// The fields of a printed paperwork label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Label {
    pub number: i64,
    pub kind: Kind,
    /// The person, the place or the folder label's name.
    pub name: String,
    /// The place, for a location release.
    pub location: String,
    pub printed_at: DateTime<Utc>,
}

impl Label {
    /// Its field-label label, stamped with when it was printed, so every copy is the same.
    pub fn payload(&self) -> LabelPayload {
        LabelPayload {
            client: "Paperwork".into(),
            project: self.kind.title().into(),
            location: self.location.clone(),
            id: u64::try_from(self.number).unwrap_or_default(),
            name: self.name.clone(),
            timestamp_utc: self.printed_at.to_rfc3339_opts(SecondsFormat::Secs, true),
            extra: BTreeMap::from([(MARK.to_string(), self.kind.code().to_string())]),
        }
    }
}

/// Whether a read label is a paperwork label, and which: its number and kind.
pub fn paperwork_of(label: &LabelPayload) -> Option<(i64, Kind)> {
    let kind = Kind::parse(label.extra.get(MARK)?)?;
    Some((i64::try_from(label.id).ok()?, kind))
}

/// What a label number names, with what its printed page shows.
struct Printed {
    label: Label,
    /// Markdown: what a release covers.
    covers: String,
    valid_for_months: Option<i32>,
    /// Who signs a location release.
    holder: String,
    /// The folder a folder label files into.
    folder_path: String,
    /// The person's or the place's page.
    holder_link: String,
    archived: bool,
    /// A release form's text as printed; None for one printed before forms kept it.
    printed_text: Option<String>,
    /// The place's address, for a location release.
    location_address: String,
}

async fn printed(conn: &mut PgConnection, number: i64) -> Result<Option<Printed>, sqlx::Error> {
    let Some(made) = sqlx::query!(
        "SELECT kind, made_at FROM paperwork_labels WHERE number = $1",
        number
    )
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(None);
    };
    let Some(kind) = Kind::parse(&made.kind) else {
        return Ok(None);
    };
    let printed_at = made.made_at.trunc_subsecs(0);
    Ok(Some(match kind {
        Kind::TalentRelease => {
            let r = sqlx::query!(
                "SELECT f.covers, f.valid_for_months, f.printed_text, t.pkid, t.name
                   FROM talent_release_forms f JOIN talent t ON t.pkid = f.talent_id
                  WHERE f.number = $1",
                number
            )
            .fetch_one(conn)
            .await?;
            Printed {
                label: Label {
                    number,
                    kind,
                    name: r.name,
                    location: String::new(),
                    printed_at,
                },
                covers: r.covers,
                valid_for_months: r.valid_for_months,
                holder: String::new(),
                folder_path: String::new(),
                holder_link: format!("/talent/{}", r.pkid),
                archived: false,
                printed_text: r.printed_text,
                location_address: String::new(),
            }
        }
        Kind::LocationRelease => {
            let r = sqlx::query!(
                "SELECT f.covers, f.valid_for_months, f.holder, f.printed_text, l.pkid, l.name,
                        l.address
                   FROM location_release_forms f JOIN locations l ON l.pkid = f.location_id
                  WHERE f.number = $1",
                number
            )
            .fetch_one(conn)
            .await?;
            Printed {
                label: Label {
                    number,
                    kind,
                    name: r.name.clone(),
                    location: r.name,
                    printed_at,
                },
                covers: r.covers,
                valid_for_months: r.valid_for_months,
                holder: r.holder,
                folder_path: String::new(),
                holder_link: format!("/locations/{}", r.pkid),
                archived: false,
                printed_text: r.printed_text,
                location_address: r.address,
            }
        }
        Kind::Folder => {
            let r = sqlx::query!(
                r#"SELECT pkid, name, folder_path, archived_at IS NOT NULL AS "archived!"
                     FROM paperwork_folders WHERE number = $1"#,
                number
            )
            .fetch_one(conn)
            .await?;
            Printed {
                label: Label {
                    number,
                    kind,
                    name: r.name,
                    location: String::new(),
                    printed_at,
                },
                covers: String::new(),
                valid_for_months: None,
                holder: String::new(),
                folder_path: r.folder_path,
                holder_link: format!("{}/{}", PaperworkFolders::PATH, r.pkid),
                archived: r.archived,
                printed_text: None,
                location_address: String::new(),
            }
        }
    }))
}

/// Who may see a label of this kind: the people who may see the person or the place, or an
/// admin for a folder label.
fn may_see(access: &Access, kind: Kind) -> bool {
    match kind {
        Kind::TalentRelease => company(access, Screen::Talent, Permission::View),
        Kind::LocationRelease => company(access, Screen::Locations, Permission::View),
        Kind::Folder => access.is_admin(),
    }
}

async fn visible(state: &AppState, signed_in: &SignedIn, number: i64) -> Result<Printed, AppError> {
    let mut conn = state.pool.acquire().await?;
    let found = printed(&mut conn, number)
        .await?
        .ok_or(AppError::NotFound)?;
    if !may_see(&signed_in.access, found.label.kind) {
        return Err(AppError::Forbidden);
    }
    Ok(found)
}

#[derive(Template)]
#[template(path = "paperwork/label.html")]
struct LabelPage {
    csrf_token: String,
    title: String,
    number: i64,
    name: String,
    folder_path: String,
    holder_link: String,
    archived: bool,
}

/// The page to print: a release form to sign, or a folder label's cover sheet.
async fn label_page(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    Path(number): Path<i64>,
) -> Result<Response, AppError> {
    let p = visible(&state, &signed_in, number).await?;
    let kind = p.label.kind;
    let wording = match kind {
        Kind::TalentRelease => Wording::Talent,
        Kind::LocationRelease => Wording::Location,
        Kind::Folder => {
            return render(LabelPage {
                csrf_token: csrf::token(&session).await?,
                title: format!("Paperwork: {}", p.label.name),
                number,
                name: p.label.name,
                folder_path: p.folder_path,
                holder_link: p.holder_link,
                archived: p.archived,
            })
        }
    };
    // A form printed before forms kept their text shows today's wording, filled in the same.
    let (text, problem) = match p.printed_text {
        Some(text) => (text, None),
        None => {
            let mut conn = state.pool.acquire().await?;
            match release_forms::load(&mut conn, wording).await? {
                Ok(loaded) => {
                    let (company_name, company_address) =
                        release_forms::company_details(&mut conn).await?;
                    let printed_on = sqlx::query_scalar!(
                        r#"SELECT to_char($1::timestamptz AT TIME ZONE $2, $3) AS "day!""#,
                        p.label.printed_at,
                        signed_in.user.time_zone.as_str(),
                        release_forms::FORM_DATE
                    )
                    .fetch_one(&mut *conn)
                    .await?;
                    let mut values = Values::from([
                        ("company", company_name),
                        ("company_address", company_address),
                        ("covers", p.covers),
                        ("term", release_forms::term(p.valid_for_months)),
                        ("form_number", number.to_string()),
                        ("printed_on", printed_on.clone()),
                        ("today", printed_on),
                    ]);
                    match kind {
                        Kind::LocationRelease => {
                            values.insert("location", p.label.name.clone());
                            values.insert("location_address", p.location_address);
                            values.insert("holder", p.holder.clone());
                        }
                        _ => {
                            values.insert("name", p.label.name.clone());
                        }
                    }
                    (release_forms::fill(&loaded.text, &values), None)
                }
                Err(problem) => (String::new(), Some(problem)),
            }
        }
    };
    // The last page: the code, and what it says, large enough to read across a room.
    let mut conn = state.pool.acquire().await?;
    let (company_name, _) = release_forms::company_details(&mut conn).await?;
    let printed = sqlx::query_scalar!(
        r#"SELECT to_char($1::timestamptz AT TIME ZONE $2, $3) || ' (' || $2 || ')' AS "when!""#,
        p.label.printed_at,
        signed_in.user.time_zone.as_str(),
        SHOW_TIME
    )
    .fetch_one(&mut *conn)
    .await?;
    let mut metadata = vec![
        ("Form", number.to_string()),
        ("Release", wording.title().to_string()),
    ];
    match kind {
        Kind::LocationRelease => {
            metadata.push(("Location", p.label.name.clone()));
            metadata.push(("Granted by", p.holder.clone()));
        }
        _ => metadata.push(("Person", p.label.name.clone())),
    }
    if !company_name.is_empty() {
        metadata.push(("Producer", company_name));
    }
    metadata.push(("Printed", printed));
    render(release_forms::FormPage {
        csrf_token: csrf::token(&session).await?,
        title: format!("{} {number}: {}", wording.title(), p.label.name),
        back_link: p.holder_link,
        back_name: p.label.name,
        number: Some(number),
        text_html: markdown(&text, None).html,
        problem,
        metadata,
    })
}

/// The label's QR code, as an image for its page (never inline in it).
async fn label_svg(
    State(state): State<AppState>,
    signed_in: SignedIn,
    Path(number): Path<i64>,
) -> Result<Response, AppError> {
    let p = visible(&state, &signed_in, number).await?;
    let svg =
        field_label::qr::label_svg(&p.label.payload(), 300).map_err(|_| AppError::Internal)?;
    Ok((
        [
            (header::CONTENT_TYPE, "image/svg+xml"),
            (header::CACHE_CONTROL, "no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        svg,
    )
        .into_response())
}

// ===== Printing a release form =====

#[derive(Deserialize)]
struct FormRequest {
    csrf_token: String,
    #[serde(default)]
    holder: String,
    covers: String,
    #[serde(default)]
    valid_for_months: String,
    /// Printed from a shoot's page: the shoot, whose details fill in the form.
    #[serde(default)]
    appointment_id: String,
}

impl FormRequest {
    /// The months it lasts: empty is never; Err is a message for the person.
    fn months(&self) -> Result<Option<i32>, String> {
        let typed = self.valid_for_months.trim();
        if typed.is_empty() {
            return Ok(None);
        }
        match typed.parse::<i32>() {
            Ok(n) if (1..=1200).contains(&n) => Ok(Some(n)),
            _ => Err(
                "How long it lasts is a number of months, from 1 to 1200, or empty for \
                      never."
                    .into(),
            ),
        }
    }

    /// The shoot it is printed from, if any.
    fn appointment(&self) -> Result<Option<Uuid>, AppError> {
        let typed = self.appointment_id.trim();
        if typed.is_empty() {
            return Ok(None);
        }
        typed.parse().map(Some).map_err(|_| AppError::BadRequest)
    }
}

/// The refusal page for a form that can't be printed: the message, and back.
async fn refused(session: &Session, message: String, back: String) -> Result<Response, AppError> {
    #[derive(Template)]
    #[template(path = "paperwork/refused.html")]
    struct Refused {
        csrf_token: String,
        message: String,
        back: String,
    }
    render(Refused {
        csrf_token: csrf::token(session).await?,
        message,
        back,
    })
}

/// What a shoot adds to a form printed from its page: its name, day, video, calendar and place
/// (the saved place, else the place typed on it), and the person's part on it. Only for someone
/// who may see the shoot; its id is never taken as proof of anything else.
async fn shoot_values(
    conn: &mut PgConnection,
    signed_in: &SignedIn,
    appointment_id: Uuid,
    talent_id: Option<Uuid>,
    values: &mut Values,
) -> Result<(), AppError> {
    let scope = appointment_scope(&mut *conn, Some(appointment_id))
        .await?
        .ok_or(AppError::NotFound)?;
    if !signed_in
        .access
        .allows(Screen::Appointments, Permission::View, scope)
    {
        return Err(AppError::Forbidden);
    }
    let a = sqlx::query!(
        r#"SELECT a.name, to_char(a.starts_at AT TIME ZONE $2, $3) AS "day!",
                  v.working_title AS video, c.name AS calendar,
                  coalesce(l.name, a.location, '') AS "location!",
                  coalesce(l.address, '') AS "location_address!",
                  coalesce((SELECT b.part FROM appointment_talent b
                             WHERE b.appointment_id = a.pkid AND b.talent_id = $4
                               AND b.archived_at IS NULL), '') AS "part!"
             FROM appointments a
             JOIN videos v ON v.pkid = a.video_id
             JOIN calendars c ON c.pkid = a.calendar_id
             LEFT JOIN locations l ON l.pkid = a.location_id AND l.archived_at IS NULL
            WHERE a.pkid = $1 AND a.archived_at IS NULL"#,
        appointment_id,
        signed_in.user.time_zone.as_str(),
        release_forms::FORM_DATE,
        talent_id
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(AppError::NotFound)?;
    values.insert("shoot", a.name);
    values.insert("shoot_date", a.day);
    values.insert("video", a.video);
    values.insert("calendar", a.calendar);
    values.insert("part", a.part);
    // A location release names its own place; the shoot's fills in a talent release.
    values.entry("location").or_insert(a.location);
    values
        .entry("location_address")
        .or_insert(a.location_address);
    Ok(())
}

/// Makes the form's label number, fills in its wording with `values` and returns the number
/// and the text to keep with the form.
async fn label_and_text(
    conn: &mut PgConnection,
    signed_in: &SignedIn,
    kind: Kind,
    wording: &str,
    mut values: Values,
) -> Result<(i64, String), sqlx::Error> {
    let made = sqlx::query!(
        r#"INSERT INTO paperwork_labels (kind) VALUES ($1)
           RETURNING number, to_char(made_at AT TIME ZONE $2, $3) AS "day!""#,
        kind.code(),
        signed_in.user.time_zone.as_str(),
        release_forms::FORM_DATE
    )
    .fetch_one(&mut *conn)
    .await?;
    let (company_name, company_address) = release_forms::company_details(conn).await?;
    values.insert("company", company_name);
    values.insert("company_address", company_address);
    values.insert("form_number", made.number.to_string());
    values.insert("printed_on", made.day.clone());
    values.insert("today", made.day);
    Ok((made.number, release_forms::fill(wording, &values)))
}

async fn print_talent_form(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    Form(form): Form<FormRequest>,
) -> Result<Response, AppError> {
    let appointment = form.appointment()?;
    let back = match appointment {
        Some(a) => format!("/appointments/{a}"),
        None => format!("/talent/{id}"),
    };
    let mut tx = write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        &form.csrf_token,
        Need::Screen(
            Screen::Talent,
            Permission::Insert,
            crate::access::Scope::Company,
        ),
    )
    .await?;
    let months = match form.months() {
        Ok(months) => months,
        Err(message) => return refused(&session, message, back).await,
    };
    if form.covers.trim().is_empty() {
        return refused(&session, "Say what the release covers.".into(), back).await;
    }
    let name = sqlx::query_scalar!(
        "SELECT name FROM talent WHERE pkid = $1 AND archived_at IS NULL",
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;
    let wording = match release_forms::load(&mut tx, Wording::Talent).await? {
        Ok(loaded) => loaded.text,
        Err(message) => return refused(&session, message, back).await,
    };
    let mut values = Values::from([
        ("name", name),
        ("covers", form.covers.trim().to_string()),
        ("term", release_forms::term(months)),
    ]);
    if let Some(appointment) = appointment {
        shoot_values(&mut tx, &signed_in, appointment, Some(id), &mut values).await?;
    }
    let (number, text) =
        label_and_text(&mut tx, &signed_in, Kind::TalentRelease, &wording, values).await?;
    sqlx::query!(
        "INSERT INTO talent_release_forms (number, talent_id, covers, valid_for_months, printed_text)
         VALUES ($1, $2, $3, $4, $5)",
        number,
        id,
        form.covers.trim(),
        months,
        text
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Redirect::to(&format!("/paperwork/{number}")).into_response())
}

async fn print_location_form(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    Form(form): Form<FormRequest>,
) -> Result<Response, AppError> {
    let appointment = form.appointment()?;
    let back = match appointment {
        Some(a) => format!("/appointments/{a}"),
        None => format!("/locations/{id}"),
    };
    let mut tx = write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        &form.csrf_token,
        Need::Screen(
            Screen::Locations,
            Permission::Insert,
            crate::access::Scope::Company,
        ),
    )
    .await?;
    let months = match form.months() {
        Ok(months) => months,
        Err(message) => return refused(&session, message, back).await,
    };
    let holder = form.holder.trim();
    if holder.is_empty() || holder.chars().count() > 200 || form.covers.trim().is_empty() {
        return refused(
            &session,
            "Say who will sign (up to 200 characters) and what the release covers.".into(),
            back,
        )
        .await;
    }
    let place = sqlx::query!(
        "SELECT name, address FROM locations WHERE pkid = $1 AND archived_at IS NULL",
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;
    let wording = match release_forms::load(&mut tx, Wording::Location).await? {
        Ok(loaded) => loaded.text,
        Err(message) => return refused(&session, message, back).await,
    };
    let mut values = Values::from([
        ("location", place.name),
        ("location_address", place.address),
        ("holder", holder.to_string()),
        ("covers", form.covers.trim().to_string()),
        ("term", release_forms::term(months)),
    ]);
    if let Some(appointment) = appointment {
        shoot_values(&mut tx, &signed_in, appointment, None, &mut values).await?;
    }
    let (number, text) =
        label_and_text(&mut tx, &signed_in, Kind::LocationRelease, &wording, values).await?;
    sqlx::query!(
        "INSERT INTO location_release_forms
                (number, location_id, holder, covers, valid_for_months, printed_text)
         VALUES ($1, $2, $3, $4, $5, $6)",
        number,
        id,
        holder,
        form.covers.trim(),
        months,
        text
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Redirect::to(&format!("/paperwork/{number}")).into_response())
}

// ===== Folder labels (admins) =====

pub struct PaperworkFolders;

static FOLDER_COLUMNS: [Column; 3] = [
    Column {
        key: "name",
        label: "Name",
        sql: "f.name",
        kind: ColumnKind::Text,
        shown: true,
    },
    Column {
        key: "folder_path",
        label: "Files into",
        sql: "f.folder_path",
        kind: ColumnKind::Text,
        shown: true,
    },
    Column {
        key: "number",
        label: "Label number",
        sql: "f.number::text",
        kind: ColumnKind::Text,
        shown: true,
    },
];

static FOLDER_DEF: ListDef = ListDef {
    code: "paperwork_folders",
    title: "Paperwork folders",
    from: "paperwork_folders f",
    id: "f.pkid",
    live: Some("f.archived_at IS NULL"),
    columns: &FOLDER_COLUMNS,
    sort: &[("name", false)],
};

static FOLDER_FIELDS: [Field; 2] = [
    Field {
        name: "name",
        label: "Name",
        kind: FieldKind::Text(200),
        required: true,
        help: "What the paperwork is, as the cover sheet shows it: Receipts, Contracts, \
               Permits.",
    },
    Field {
        name: "folder_path",
        label: "Folder on the NAS",
        kind: FieldKind::Text(1000),
        required: true,
        help: "Below the file root, such as _company/paperwork/receipts. A PDF scanned with \
               this label moves in here; it is made if need be.",
    },
];

impl ListResource for PaperworkFolders {
    const PATH: &'static str = "/admin/paperwork-folders";
    const DEF: &'static ListDef = &FOLDER_DEF;

    fn can_view(access: &Access) -> bool {
        access.is_admin()
    }

    fn can_insert(access: &Access) -> bool {
        access.is_admin()
    }
}

impl Resource for PaperworkFolders {
    const NOUN: &'static str = "paperwork folder";
    const FIELDS: &'static [Field] = &FOLDER_FIELDS;

    async fn choices(
        _conn: &mut PgConnection,
        _access: &Access,
    ) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
        Ok(HashMap::new())
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            "SELECT name, folder_path FROM paperwork_folders WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.name.clone(),
            values: HashMap::from([
                ("name".into(), r.name),
                ("folder_path".into(), r.folder_path),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        let name = input.text("name");
        sqlx::query_scalar!(
            "WITH l AS (INSERT INTO paperwork_labels (kind) VALUES ('folder') RETURNING number)
             INSERT INTO paperwork_folders (number, name, folder_path)
             SELECT l.number, $1, $2 FROM l
             RETURNING pkid",
            name.trim(),
            tidy(&input.text("folder_path")),
        )
        .fetch_one(conn)
        .await
    }

    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        let name = input.text("name");
        sqlx::query!(
            "UPDATE paperwork_folders SET name = $2, folder_path = $3
              WHERE pkid = $1 AND archived_at IS NULL",
            id,
            name.trim(),
            tidy(&input.text("folder_path")),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    async fn archive(conn: &mut PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
        let done = sqlx::query!(
            "UPDATE paperwork_folders SET archived_at = now() WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .execute(conn)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    fn explain(constraint: &str) -> Option<&'static str> {
        Some(match constraint {
            "paperwork_folders_name_unique" => "Another paperwork folder has that name.",
            "paperwork_folders_name_ok" => "Give it a name of up to 200 characters.",
            "paperwork_folders_folder_ok" => {
                "Give a folder below the file root, folder names separated by /, with no . or \
                 .. parts."
            }
            "paperwork_folders_not_inbox" => {
                "Not the paperwork inbox: what files into it would be read again."
            }
            _ => return None,
        })
    }

    async fn page(ctx: PageContext<'_>) -> Result<Response, AppError> {
        #[derive(Template)]
        #[template(path = "paperwork/folder.html")]
        struct FolderPage {
            title: String,
            path: &'static str,
            list_title: &'static str,
            id: Uuid,
            form: FormView,
            has_diagram: bool,
            notice: Option<&'static str>,
            csrf_token: String,
            number: i64,
        }
        let number = sqlx::query_scalar!(
            "SELECT number FROM paperwork_folders WHERE pkid = $1",
            ctx.id
        )
        .fetch_one(ctx.pool)
        .await?;
        render(FolderPage {
            title: ctx.record.title,
            path: Self::PATH,
            list_title: Self::DEF.title,
            id: ctx.id,
            has_diagram: ctx.form.has_diagram(),
            form: ctx.form,
            notice: ctx.notice,
            csrf_token: ctx.csrf_token.to_string(),
            number,
        })
    }
}

/// Folders as people type them: Windows separators and slashes at either end are tidied away.
fn tidy(typed: &str) -> String {
    typed
        .trim()
        .replace('\\', "/")
        .trim_matches('/')
        .to_string()
}

// ===== Reading and filing the inbox =====

/// Whether the server reads this file in the inbox: a PDF, or a photo of the paper.
pub fn readable(path: &str) -> bool {
    uploads::has_extension(path, &["pdf"]) || uploads::has_extension(path, &PHOTOS)
}

/// The label in a scan and the page it is on (1 for a photo); Err says why the file couldn't
/// be read. Blocking: run it off the async threads.
pub fn read_file(path: &FsPath) -> Result<Option<(u32, LabelPayload)>, String> {
    use field_label::pdf::{self, PdfError};
    if pdf::is_pdf(path) {
        pdf::try_find_label(path).map_err(|err| match err {
            PdfError::Encrypted => "It is password-protected, so it can't be read.".to_string(),
            PdfError::Invalid => "It isn't a PDF that can be read (damaged?).".to_string(),
            PdfError::Io(_) => "It couldn't be read from the NAS.".to_string(),
        })
    } else {
        let gray = image::open(path)
            .map_err(|_| "It isn't a picture that can be read.".to_string())?
            .to_luma8();
        Ok(field_label::qr::decode_label(&gray).map(|label| (1, label)))
    }
}

/// What became of one scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Filed where it now is, by the label `number` on `page`.
    Filed { number: i64, page: i32, to: String },
    /// Left in the inbox, and why.
    Left {
        number: Option<i64>,
        page: Option<i32>,
        why: String,
    },
}

fn left(why: impl Into<String>) -> Outcome {
    Outcome::Left {
        number: None,
        page: None,
        why: why.into(),
    }
}

/// A scan in the inbox, as the walk found it.
struct Scan {
    path: String,
    modified: DateTime<Utc>,
}

/// What one read of the inbox did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Inbox {
    /// New scans filed by their labels.
    pub filed: usize,
    /// New scans left in the inbox, each with its reason on Scanned paperwork.
    pub left: usize,
    /// Scans less than a minute old, still being written: read at the next look.
    pub waiting: usize,
}

impl Inbox {
    /// How many new scans were read.
    pub fn read(&self) -> usize {
        self.filed + self.left
    }
}

/// Only one read of the inbox runs at a time; another waits for it.
static FILING: Semaphore = Semaphore::const_new(1);

/// Reads and files every scan in the inbox the server hasn't read in its present state. None
/// when there is no file root. Part of every look for new files (`found_files::scan`).
pub async fn file_inbox(pool: &PgPool, meta: &RequestMeta) -> Result<Option<Inbox>, AppError> {
    let _running = FILING.acquire().await.map_err(|_| AppError::Internal)?;
    let mut conn = pool.acquire().await?;
    let Some(root) = files::root(&mut conn).await? else {
        return Ok(None);
    };
    drop(conn);
    let root_path = PathBuf::from(&root.path);
    let settled = Utc::now() - chrono::Duration::seconds(SETTLE_SECONDS);
    let (scans, waiting): (Vec<Scan>, usize) = tokio::task::spawn_blocking(move || {
        let (settled, fresh): (Vec<_>, Vec<_>) = found_files::walk(&root_path, INBOX, &[])
            .into_iter()
            .filter(|seen| readable(&seen.path))
            .partition(|seen| seen.modified <= settled);
        let scans = settled
            .into_iter()
            .map(|seen| Scan {
                path: seen.path,
                // As the database keeps it, so the next look finds the same time.
                modified: seen.modified.trunc_subsecs(6),
            })
            .collect();
        (scans, fresh.len())
    })
    .await
    .map_err(|_| AppError::Internal)?;
    let mut done = Inbox {
        waiting,
        ..Inbox::default()
    };
    for scan in scans {
        let known = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM paperwork_scans
                               WHERE path = $1 AND modified_at = $2) AS "known!""#,
            scan.path,
            scan.modified
        )
        .fetch_one(pool)
        .await?;
        if known {
            continue;
        }
        let Some(file) = files::locate(&root.path, &scan.path).await else {
            continue; // gone since the walk
        };
        let label = tokio::task::spawn_blocking(move || read_file(&file))
            .await
            .map_err(|_| AppError::Internal)?;
        if file_scan(pool, meta, &root.path, &scan, label).await? {
            done.filed += 1;
        } else {
            done.left += 1;
        }
    }
    Ok(Some(done))
}

/// Files one scan by the label read from it, and records what became of it. Whether it was
/// filed.
async fn file_scan(
    pool: &PgPool,
    meta: &RequestMeta,
    root: &str,
    scan: &Scan,
    label: Result<Option<(u32, LabelPayload)>, String>,
) -> Result<bool, AppError> {
    let outcome = match label {
        Err(why) => left(why),
        Ok(None) => left(if field_label::pdf::is_pdf(FsPath::new(&scan.path)) {
            format!(
                "No label found on its last {} pages.",
                field_label::pdf::MAX_PAGES
            )
        } else {
            "No label found in the picture.".to_string()
        }),
        Ok(Some((page, label))) => {
            let page = i32::try_from(page).unwrap_or(i32::MAX);
            match paperwork_of(&label) {
                None => Outcome::Left {
                    number: None,
                    page: Some(page),
                    why: format!(
                        "The label on page {page} isn't a paperwork label (a shoot's slate?)."
                    ),
                },
                Some((number, kind)) => {
                    file_by(pool, None, meta, root, scan, number, kind, page).await?
                }
            }
        }
    };
    let (number, page, to, why) = match &outcome {
        Outcome::Filed { number, page, to } => (Some(*number), Some(*page), Some(to), None),
        Outcome::Left { number, page, why } => (*number, *page, None, Some(why)),
    };
    let mut tx = crate::audit::begin(pool, None, meta).await?;
    sqlx::query!(
        "INSERT INTO paperwork_scans (path, modified_at, number, page, filed_path, problem)
         VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT (path, modified_at) DO NOTHING",
        scan.path,
        scan.modified,
        number,
        page,
        to,
        why
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(to.is_some())
}

/// Files a scan whose label is paperwork label `number` of `kind`. The file moves first and
/// its record follows; if the record fails, the file goes back to the inbox.
#[allow(clippy::too_many_arguments)]
async fn file_by(
    pool: &PgPool,
    actor: Option<Uuid>,
    meta: &RequestMeta,
    root: &str,
    scan: &Scan,
    number: i64,
    kind: Kind,
    page: i32,
) -> Result<Outcome, AppError> {
    let stray = |why: String| Outcome::Left {
        number: None,
        page: Some(page),
        why,
    };
    let refused = |why: String| Outcome::Left {
        number: Some(number),
        page: Some(page),
        why,
    };
    let mut conn = pool.acquire().await?;
    let known = sqlx::query_scalar!(
        "SELECT kind FROM paperwork_labels WHERE number = $1",
        number
    )
    .fetch_optional(&mut *conn)
    .await?;
    if known.as_deref() != Some(kind.code()) {
        return Ok(stray(format!(
            "Paperwork label {number} on page {page} isn't one this app printed."
        )));
    }
    let extension = scan
        .path
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_else(|| "pdf".into());
    let release_name = format!("{}_release.{extension}", scan.modified.format("%Y-%m-%d"));
    // Where it goes, and under what name.
    let (folder, name) = match kind {
        Kind::TalentRelease => {
            let r = sqlx::query!(
                r#"SELECT t.name, t.archived_at IS NOT NULL AS "archived!",
                          (SELECT x.file_path FROM talent_releases x WHERE x.form_number = f.number)
                            AS filed
                     FROM talent_release_forms f JOIN talent t ON t.pkid = f.talent_id
                    WHERE f.number = $1"#,
                number
            )
            .fetch_one(&mut *conn)
            .await?;
            if r.archived {
                return Ok(refused(format!(
                    "Release form {number} is for {}, who is archived.",
                    r.name
                )));
            }
            if r.filed.is_some() || already_filed(&mut conn, number).await? {
                return Ok(refused(format!(
                    "Release form {number} for {} was already filed: this looks like a second \
                     scan of it.",
                    r.name
                )));
            }
            let folder = sqlx::query_scalar!(
                r#"SELECT coalesce(t.folder_path, talent_folder(t.pkid)) AS "folder!"
                     FROM talent_release_forms f JOIN talent t ON t.pkid = f.talent_id
                    WHERE f.number = $1"#,
                number
            )
            .fetch_one(&mut *conn)
            .await?;
            (folder, Some(release_name))
        }
        Kind::LocationRelease => {
            let r = sqlx::query!(
                r#"SELECT l.name, l.archived_at IS NOT NULL AS "archived!",
                          (SELECT x.file_path FROM location_releases x WHERE x.form_number = f.number)
                            AS filed
                     FROM location_release_forms f JOIN locations l ON l.pkid = f.location_id
                    WHERE f.number = $1"#,
                number
            )
            .fetch_one(&mut *conn)
            .await?;
            if r.archived {
                return Ok(refused(format!(
                    "Release form {number} is for {}, which is archived.",
                    r.name
                )));
            }
            if r.filed.is_some() || already_filed(&mut conn, number).await? {
                return Ok(refused(format!(
                    "Release form {number} for {} was already filed: this looks like a second \
                     scan of it.",
                    r.name
                )));
            }
            let folder = sqlx::query_scalar!(
                r#"SELECT coalesce(l.folder_path, location_folder(l.pkid)) AS "folder!"
                     FROM location_release_forms f JOIN locations l ON l.pkid = f.location_id
                    WHERE f.number = $1"#,
                number
            )
            .fetch_one(&mut *conn)
            .await?;
            (folder, Some(release_name))
        }
        Kind::Folder => {
            let r = sqlx::query!(
                r#"SELECT name, folder_path, archived_at IS NOT NULL AS "archived!"
                     FROM paperwork_folders WHERE number = $1"#,
                number
            )
            .fetch_one(&mut *conn)
            .await?;
            if r.archived {
                return Ok(refused(format!(
                    "Paperwork label {number} ({}) is archived.",
                    r.name
                )));
            }
            // A standard name too: the day it was scanned and the label's name.
            let name = format!(
                "{}_{}.{extension}",
                scan.modified.format("%Y-%m-%d"),
                uploads::safe_name(&r.name).replace(' ', "-").to_lowercase()
            );
            (r.folder_path, Some(name))
        }
    };
    drop(conn);
    let Some(moved) = uploads::move_as(root, &scan.path, &folder, name.as_deref()).await else {
        return Ok(refused(format!(
            "It couldn't be moved into {folder}. Check that the server may write there."
        )));
    };
    let saved = async {
        let mut tx = crate::audit::begin(pool, actor, meta).await?;
        match kind {
            Kind::TalentRelease => {
                sqlx::query!(
                    "UPDATE talent t SET folder_path = $2
                       FROM talent_release_forms f
                      WHERE f.number = $1 AND t.pkid = f.talent_id AND t.folder_path IS NULL",
                    number,
                    folder
                )
                .execute(&mut *tx)
                .await?;
                sqlx::query!(
                    "INSERT INTO talent_releases
                            (talent_id, covers, signed_at, expires_at, file_path, form_number)
                     SELECT talent_id, covers, $2::timestamptz,
                            $2::timestamptz + make_interval(months => valid_for_months),
                            $3, number
                       FROM talent_release_forms WHERE number = $1",
                    number,
                    scan.modified,
                    moved
                )
                .execute(&mut *tx)
                .await?;
            }
            Kind::LocationRelease => {
                sqlx::query!(
                    "UPDATE locations l SET folder_path = $2
                       FROM location_release_forms f
                      WHERE f.number = $1 AND l.pkid = f.location_id AND l.folder_path IS NULL",
                    number,
                    folder
                )
                .execute(&mut *tx)
                .await?;
                sqlx::query!(
                    "INSERT INTO location_releases
                            (location_id, holder, covers, signed_at, expires_at, file_path,
                             form_number)
                     SELECT location_id, holder, covers, $2::timestamptz,
                            $2::timestamptz + make_interval(months => valid_for_months), $3, number
                       FROM location_release_forms WHERE number = $1",
                    number,
                    scan.modified,
                    moved
                )
                .execute(&mut *tx)
                .await?;
            }
            Kind::Folder => {}
        }
        tx.commit().await?;
        Ok::<_, sqlx::Error>(())
    }
    .await;
    match saved {
        Ok(()) => Ok(Outcome::Filed {
            number,
            page,
            to: moved,
        }),
        Err(err) => {
            let file_name = scan.path.rsplit('/').next();
            let back =
                uploads::move_as(root, &moved, uploads::folder_of(&scan.path), file_name).await;
            if back.as_deref() != Some(scan.path.as_str()) {
                tracing::warn!(from = scan.path, to = moved, "a scan couldn't go back");
            }
            Err(err.into())
        }
    }
}

/// Whether `access` may file paperwork of this kind by hand: Insert on Talent or on Locations
/// for a release (as printing one takes), an admin for a folder label.
pub fn may_file(access: &Access, kind: Kind) -> bool {
    match kind {
        Kind::TalentRelease => company(access, Screen::Talent, Permission::Insert),
        Kind::LocationRelease => company(access, Screen::Locations, Permission::Insert),
        Kind::Folder => access.is_admin(),
    }
}

/// A paperwork label read from a find, as its page shows it.
pub struct Found {
    pub number: i64,
    pub kind: Kind,
    /// "Signed talent release form 12 for Ada Lovelace".
    pub text: String,
    /// The person's, the place's or the paperwork folder's page.
    pub link: String,
}

/// What a label read from a find names, when it is paperwork this app printed.
pub async fn found(
    conn: &mut PgConnection,
    label: &LabelPayload,
) -> Result<Option<Found>, sqlx::Error> {
    let Some((number, kind)) = paperwork_of(label) else {
        return Ok(None);
    };
    let Some(p) = printed(conn, number).await? else {
        return Ok(None);
    };
    if p.label.kind != kind {
        return Ok(None);
    }
    let text = match kind {
        Kind::TalentRelease => format!("Signed talent release form {number} for {}", p.label.name),
        Kind::LocationRelease => {
            format!("Signed location release form {number} for {}", p.label.name)
        }
        Kind::Folder => format!(
            "Paperwork for the folder {} ({})",
            p.folder_path, p.label.name
        ),
    };
    Ok(Some(Found {
        number,
        kind,
        text,
        link: p.holder_link,
    }))
}

/// Files a find (a file the scanner found in a calendar's folders) by the paperwork label in
/// it, as the inbox files a scan, for the person `actor`: the file is read again, moved where
/// its label says, and the find is marked filed, naming the scan record. The caller has checked
/// Found files modify and [`may_file`]. Ok(Err) is a message for the person; nothing is
/// recorded then.
pub async fn file_found(
    pool: &PgPool,
    actor: Uuid,
    meta: &RequestMeta,
    root: &str,
    found_id: Uuid,
    path: &str,
) -> Result<Result<String, String>, AppError> {
    let Some(file) = files::locate(root, path).await else {
        return Ok(Err(format!("{path} is no longer on the NAS.")));
    };
    let modified = tokio::fs::metadata(&file)
        .await
        .and_then(|m| m.modified())
        .map(DateTime::<Utc>::from)
        .map_err(|_| AppError::Internal)?
        .trunc_subsecs(6);
    let label = tokio::task::spawn_blocking(move || read_file(&file))
        .await
        .map_err(|_| AppError::Internal)?;
    let (page, number, kind) = match label {
        Err(why) => return Ok(Err(why)),
        Ok(Some((page, label))) => match paperwork_of(&label) {
            Some((number, kind)) => (i32::try_from(page).unwrap_or(i32::MAX), number, kind),
            None => return Ok(Err("Its label isn't a paperwork label.".into())),
        },
        Ok(None) => return Ok(Err("No paperwork label was found in it.".into())),
    };
    let scan = Scan {
        path: path.to_string(),
        modified,
    };
    let to = match file_by(pool, Some(actor), meta, root, &scan, number, kind, page).await? {
        Outcome::Filed { to, .. } => to,
        Outcome::Left { why, .. } => return Ok(Err(why)),
    };
    let mut tx = crate::audit::begin(pool, Some(actor), meta).await?;
    let scan_id = sqlx::query_scalar!(
        "INSERT INTO paperwork_scans (path, modified_at, number, page, filed_path)
         VALUES ($1, $2, $3, $4, $5) RETURNING pkid",
        scan.path,
        scan.modified,
        number,
        page,
        to
    )
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query!(
        "UPDATE found_files SET ignored_at = now(), filed_scan_id = $2
          WHERE pkid = $1 AND asset_id IS NULL",
        found_id,
        scan_id
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Ok(to))
}

/// Whether an archived release came from this form too (the live check is in the caller).
async fn already_filed(conn: &mut PgConnection, number: i64) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM talent_releases WHERE form_number = $1)
               OR EXISTS (SELECT 1 FROM location_releases WHERE form_number = $1) AS "filed!""#,
        number
    )
    .fetch_one(conn)
    .await
}

// ===== The Scanned paperwork page =====

/// Who may see what scans became of: names of people are in the paths.
fn may_see_scans(access: &Access) -> bool {
    company(access, Screen::Talent, Permission::View)
}

struct ScanRow {
    path: String,
    read: String,
    number: Option<i64>,
    filed_path: Option<String>,
    problem: Option<String>,
}

#[derive(Template)]
#[template(path = "paperwork/scans.html")]
struct ScansPage {
    csrf_token: String,
    /// What the look just asked for did.
    notice: Option<String>,
    /// Every scan read so far, how many were filed, and how many weren't.
    totals: (i64, i64, i64),
    inbox: String,
    rows: Vec<ScanRow>,
    your_zone: String,
}

/// What a look for new files did, as the Scanned paperwork page was sent back to say.
#[derive(Deserialize, Default)]
struct Looked {
    filed: Option<usize>,
    left: Option<usize>,
    waiting: Option<usize>,
    found: Option<usize>,
    no_root: Option<u8>,
}

/// The words for what a read of the inbox did, for this page and Found files.
pub fn inbox_text(filed: usize, left: usize, waiting: usize) -> String {
    let mut text = format!("Scanned paperwork: {filed} filed, {left} left in the inbox");
    if waiting > 0 {
        text.push_str(&format!(
            ", and {waiting} still arriving (less than a minute old), read at the next look"
        ));
    }
    text.push('.');
    text
}

async fn scans_page(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    Query(looked): Query<Looked>,
) -> Result<Response, AppError> {
    if !may_see_scans(&signed_in.access) {
        return Err(AppError::Forbidden);
    }
    let zone = signed_in.user.time_zone.clone();
    let rows = sqlx::query!(
        r#"SELECT path, to_char(read_at AT TIME ZONE $1, $2) AS "read!", number, filed_path,
                  problem
             FROM paperwork_scans ORDER BY read_at DESC LIMIT 200"#,
        zone,
        SHOW_TIME
    )
    .fetch_all(&state.pool)
    .await?
    .into_iter()
    .map(|r| ScanRow {
        path: r.path,
        read: r.read,
        number: r.number,
        filed_path: r.filed_path,
        problem: r.problem,
    })
    .collect();
    let notice = if looked.no_root.is_some() {
        Some("There is no file root yet: an admin sets it under Admin > Settings.".to_string())
    } else {
        looked.filed.map(|filed| {
            format!(
                "Looked for new files: {} new on Found files. {}",
                looked.found.unwrap_or(0),
                inbox_text(filed, looked.left.unwrap_or(0), looked.waiting.unwrap_or(0))
            )
        })
    };
    let totals = sqlx::query!(
        r#"SELECT count(*) AS "read!", count(filed_path) AS "filed!",
                  count(problem) AS "left!"
             FROM paperwork_scans"#
    )
    .fetch_one(&state.pool)
    .await?;
    render(ScansPage {
        notice,
        totals: (totals.read, totals.filed, totals.left),
        csrf_token: csrf::token(&session).await?,
        inbox: INBOX.into(),
        rows,
        your_zone: zone,
    })
}

#[derive(Deserialize)]
struct LookForm {
    csrf_token: String,
}

async fn look_now(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Form(form): Form<LookForm>,
) -> Result<Response, AppError> {
    csrf::verify(&session, &form.csrf_token).await?;
    if !may_see_scans(&signed_in.access) {
        return Err(AppError::Forbidden);
    }
    // The whole look: the NAS for Found files and the inbox, before the page comes back.
    let to = match found_files::scan(&state.pool, &meta).await? {
        Some(done) => format!(
            "/paperwork?found={}&filed={}&left={}&waiting={}",
            done.found, done.paperwork.filed, done.paperwork.left, done.paperwork.waiting
        ),
        None => "/paperwork?no_root=1".to_string(),
    };
    Ok(Redirect::to(&to).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn label(kind: Kind) -> Label {
        Label {
            number: 7,
            kind,
            name: "Jane Doe".into(),
            location: String::new(),
            printed_at: DateTime::parse_from_rfc3339("2026-12-05T10:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
        }
    }

    #[test]
    fn a_paperwork_label_says_its_kind() {
        for kind in [Kind::TalentRelease, Kind::LocationRelease, Kind::Folder] {
            let payload = label(kind).payload();
            assert_eq!(payload.id, 7);
            assert_eq!(payload.timestamp_utc, "2026-12-05T10:00:00Z");
            assert_eq!(paperwork_of(&payload), Some((7, kind)));
        }
    }

    #[test]
    fn a_slate_is_not_paperwork() {
        let mut payload = label(Kind::Folder).payload();
        payload.extra.clear();
        assert_eq!(paperwork_of(&payload), None);
        payload.extra.insert(MARK.into(), "receipt".into());
        assert_eq!(paperwork_of(&payload), None);
    }

    #[test]
    fn pdfs_and_photos_are_read() {
        assert!(readable("_company/paperwork/inbox/scan 001.PDF"));
        assert!(readable("_company/paperwork/inbox/IMG_1.jpg"));
        assert!(!readable("_company/paperwork/inbox/notes.txt"));
    }

    #[test]
    fn typed_folders_are_tidied() {
        assert_eq!(
            tidy(" /_company\\paperwork/receipts/ "),
            "_company/paperwork/receipts"
        );
    }
}
