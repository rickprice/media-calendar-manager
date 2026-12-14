//! The wording of the printed release forms (README, "Release forms").
//!
//! A release form's text is a Markdown template with fields in double braces, such as
//! `{{ name }}`. The app has its own wording built in (`templates/release_forms/`, written for
//! Ontario as a starting point, not legal advice). A company replaces it with a lawyer's
//! wording by saving its own file as `_company/paperwork/forms/talent_release.md` or
//! `location_release.md` under the file root: the next form printed uses it, with no rebuild.
//!
//! A form printed to be signed keeps its filled-in text (`printed_text`), so a reprint says
//! what the signed copy says even after the wording changes. Blank forms carry no code and are
//! filed by hand on the person's or the place's page.

use std::collections::BTreeMap;

use askama::Template;
use axum::{
    extract::{Path, State},
    http::header,
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use sqlx::PgConnection;
use tower_sessions::Session;

use crate::{
    access::{Permission, Screen},
    auth::SignedIn,
    csrf,
    error::{render, AppError},
    files,
    markdown::markdown,
    shoots::company,
    AppState,
};

/// Where a company's own wording lives, below the file root.
pub const FORMS_DIR: &str = "_company/paperwork/forms";

/// The largest wording file read.
const MAX_BYTES: u64 = 256 * 1024;

/// The fields a form's wording may use, and what each prints. Empty ones print a line to
/// write on.
pub const FIELDS: [(&str, &str); 18] = [
    ("company", "The company's name (Admin > Settings), the Producer"),
    ("company_address", "The company's address (Admin > Settings)"),
    ("name", "Talent release: the person's name"),
    ("part", "Talent release printed from a shoot: their part on it (Host, Guest)"),
    ("location", "The place's name: the shoot's place on a talent release"),
    ("location_address", "The place's address"),
    ("holder", "Location release: who signs for the place"),
    ("covers", "What the release covers, as typed when printing (Markdown)"),
    ("term", "How long it lasts: \"in perpetuity (it does not expire)\" or \"for 2 years from the day it is signed\""),
    ("shoot", "Printed from a shoot: the shoot's name"),
    ("shoot_date", "Printed from a shoot: the day it starts"),
    ("video", "Printed from a shoot: the video's working title"),
    ("calendar", "Printed from a shoot: the video's calendar (brand)"),
    ("form_number", "The form's number, also in its QR code"),
    ("printed_on", "The day the form was made"),
    ("line", "Always a long line to write on (signatures)"),
    ("short_line", "Always a short line to write on (dates)"),
    ("today", "Today's date, when the page is printed"),
];

/// The two release forms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wording {
    Talent,
    Location,
}

impl Wording {
    pub const ALL: [Wording; 2] = [Wording::Talent, Wording::Location];

    /// The file name, built in and on the NAS.
    pub fn file_name(self) -> &'static str {
        match self {
            Wording::Talent => "talent_release.md",
            Wording::Location => "location_release.md",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Wording::Talent => "Talent (model) release",
            Wording::Location => "Location release",
        }
    }

    /// Its part of the blank form's address.
    pub fn slug(self) -> &'static str {
        match self {
            Wording::Talent => "talent",
            Wording::Location => "location",
        }
    }

    fn parse(slug: &str) -> Option<Wording> {
        Wording::ALL.into_iter().find(|w| w.slug() == slug)
    }

    /// The wording that comes with the app.
    pub fn built_in(self) -> &'static str {
        match self {
            Wording::Talent => include_str!("../templates/release_forms/talent_release.md"),
            Wording::Location => include_str!("../templates/release_forms/location_release.md"),
        }
    }

    /// Where a company's own wording goes, below the file root.
    pub fn nas_path(self) -> String {
        format!("{FORMS_DIR}/{}", self.file_name())
    }
}

/// The wording in use, and where it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loaded {
    pub text: String,
    /// The company's own file below the file root; None: the built-in wording.
    pub from_nas: Option<String>,
}

/// The wording to print: the company's own file when there is one, else the built-in one.
/// Err is a message for the person: a file that is there but can't be used stops printing,
/// so a form never goes out with wording the company didn't choose.
pub async fn load(
    conn: &mut PgConnection,
    wording: Wording,
) -> Result<Result<Loaded, String>, AppError> {
    let built_in = Ok(Loaded {
        text: wording.built_in().to_string(),
        from_nas: None,
    });
    let Some(root) = files::root(conn).await? else {
        return Ok(built_in);
    };
    let relative = wording.nas_path();
    let full = files::full_path(&root.path, &relative);
    let meta = match tokio::fs::metadata(&full).await {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(built_in),
        Err(_) => {
            return Ok(Err(format!(
                "The server can't read {relative}, the company's own wording."
            )))
        }
    };
    if !meta.is_file() || meta.len() > MAX_BYTES {
        return Ok(Err(format!(
            "{relative} is not a Markdown file of at most 256 KB, so the company's own wording \
             can't be used."
        )));
    }
    match tokio::fs::read_to_string(&full).await {
        Ok(text) if !text.trim().is_empty() => Ok(Ok(Loaded {
            text,
            from_nas: Some(relative),
        })),
        Ok(_) => Ok(Err(format!(
            "{relative} is empty. Remove it to use the built-in wording."
        ))),
        Err(_) => Ok(Err(format!(
            "The server can't read {relative} as text (save it as UTF-8 Markdown)."
        ))),
    }
}

/// The company's name and address, as saved (empty when not).
pub async fn company_details(conn: &mut PgConnection) -> Result<(String, String), sqlx::Error> {
    let r = sqlx::query!("SELECT company_name, company_address FROM app_settings")
        .fetch_one(conn)
        .await?;
    Ok((
        r.company_name.unwrap_or_default(),
        r.company_address.unwrap_or_default(),
    ))
}

/// How long a release lasts, for `{{ term }}`.
pub fn term(months: Option<i32>) -> String {
    match months {
        None => "in perpetuity (it does not expire)".into(),
        Some(1) => "for one month from the day it is signed".into(),
        Some(12) => "for one year from the day it is signed".into(),
        Some(n) if n % 12 == 0 => format!("for {} years from the day it is signed", n / 12),
        Some(n) => format!("for {n} months from the day it is signed"),
    }
}

/// The values a form is filled in with: field name to plain text (`covers` is Markdown).
pub type Values = BTreeMap<&'static str, String>;

const LINE: usize = 36;
const SHORT_LINE: usize = 14;

fn blank(length: usize) -> String {
    "\\_".repeat(length)
}

/// Text that prints as typed in Markdown: every ASCII punctuation mark escaped, and its lines
/// joined with commas so it stays on its line of the form.
fn plain(text: &str) -> String {
    let escape = |line: &str| {
        let mut out = String::with_capacity(line.len());
        for c in line.chars() {
            if c.is_ascii_punctuation() {
                out.push('\\');
            }
            out.push(c);
        }
        out
    };
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(escape)
        .collect::<Vec<_>>()
        .join(", ")
}

/// A field's name in `{{ name }}`, if `inner` is one.
fn field_name(inner: &str) -> Option<&str> {
    let name = inner.trim();
    (!name.is_empty() && name.chars().all(|c| c.is_ascii_lowercase() || c == '_')).then_some(name)
}

fn known(name: &str) -> bool {
    FIELDS.iter().any(|(field, _)| *field == name)
}

/// The template with its fields filled in. A known field with no value prints a line to write
/// on (several for `covers`); anything in braces that isn't a known field is left as written,
/// so a typo shows on the page.
pub fn fill(template: &str, values: &Values) -> String {
    let mut out = String::with_capacity(template.len() + 512);
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        let Some(len) = rest[start + 2..].find("}}") else {
            break;
        };
        let inner = &rest[start + 2..start + 2 + len];
        out.push_str(&rest[..start]);
        match field_name(inner).filter(|name| known(name)) {
            Some("line") => out.push_str(&blank(LINE)),
            Some("short_line") => out.push_str(&blank(SHORT_LINE)),
            Some(name) => {
                let value = values.get(name).map(|v| v.trim()).unwrap_or_default();
                if name == "covers" {
                    if value.is_empty() {
                        out.push_str(&[blank(60), blank(60), blank(60)].join("\n\n"));
                    } else {
                        out.push_str(value);
                    }
                } else if value.is_empty() {
                    out.push_str(&blank(LINE));
                } else {
                    out.push_str(&plain(value));
                }
            }
            None => out.push_str(&rest[start..start + 4 + len]),
        }
        rest = &rest[start + 4 + len..];
    }
    out.push_str(rest);
    out
}

/// The names in braces in a template that are not fields, to warn about.
pub fn unknown_fields(template: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        let Some(len) = rest[start + 2..].find("}}") else {
            break;
        };
        let inner = rest[start + 2..start + 2 + len].trim().to_string();
        if !field_name(&inner).is_some_and(known) && !found.contains(&inner) {
            found.push(inner);
        }
        rest = &rest[start + 4 + len..];
    }
    found
}

/// A date as printed on a form, in the viewer's zone: "December 14, 2026".
pub const FORM_DATE: &str = "FMMonth FMDD, YYYY";

/// What one form says about its wording, for the settings page.
pub struct Status {
    pub title: &'static str,
    pub slug: &'static str,
    pub nas_path: String,
    /// "built-in", or the company's own file.
    pub in_use: String,
    /// Why the company's own file can't be used.
    pub problem: Option<String>,
    pub unknown: Vec<String>,
}

pub async fn statuses(conn: &mut PgConnection) -> Result<Vec<Status>, AppError> {
    let mut out = Vec::new();
    for wording in Wording::ALL {
        let loaded = load(&mut *conn, wording).await?;
        out.push(match loaded {
            Ok(loaded) => Status {
                title: wording.title(),
                slug: wording.slug(),
                nas_path: wording.nas_path(),
                unknown: unknown_fields(&loaded.text),
                in_use: match loaded.from_nas {
                    Some(path) => format!("the company's own wording, {path}"),
                    None => "the built-in wording".into(),
                },
                problem: None,
            },
            Err(problem) => Status {
                title: wording.title(),
                slug: wording.slug(),
                nas_path: wording.nas_path(),
                unknown: Vec::new(),
                in_use: "none: forms can't be printed".into(),
                problem: Some(problem),
            },
        });
    }
    Ok(out)
}

// ===== Pages =====

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/release-forms/{kind}", get(blank_form))
        .route("/release-forms/{kind}/wording.md", get(built_in_wording))
}

/// The page that prints a release form: its filled-in text, and its code when it has one.
#[derive(Template)]
#[template(path = "paperwork/release_form.html")]
pub struct FormPage {
    pub csrf_token: String,
    pub title: String,
    /// The breadcrumb's link back.
    pub back_link: String,
    pub back_name: String,
    /// Its label number; None for a blank form, which has no code.
    pub number: Option<i64>,
    pub text_html: String,
    pub problem: Option<String>,
    /// What the code says, printed large beside it on its own last page.
    pub metadata: Vec<(&'static str, String)>,
}

fn screen_of(wording: Wording) -> Screen {
    match wording {
        Wording::Talent => Screen::Talent,
        Wording::Location => Screen::Locations,
    }
}

/// A blank form, with only the company filled in, for someone not yet in the app.
async fn blank_form(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    Path(kind): Path<String>,
) -> Result<Response, AppError> {
    let wording = Wording::parse(&kind).ok_or(AppError::NotFound)?;
    if !company(&signed_in.access, screen_of(wording), Permission::View) {
        return Err(AppError::Forbidden);
    }
    let mut conn = state.pool.acquire().await?;
    let (company_name, company_address) = company_details(&mut conn).await?;
    let today = sqlx::query_scalar!(
        r#"SELECT to_char(now() AT TIME ZONE $1, $2) AS "today!""#,
        signed_in.user.time_zone.as_str(),
        FORM_DATE
    )
    .fetch_one(&mut *conn)
    .await?;
    let (text_html, problem) = match load(&mut conn, wording).await? {
        Ok(loaded) => {
            let values = Values::from([
                ("company", company_name),
                ("company_address", company_address),
                ("form_number", "(blank)".into()),
                ("printed_on", today.clone()),
                ("today", today),
            ]);
            (markdown(&fill(&loaded.text, &values), None).html, None)
        }
        Err(problem) => (String::new(), Some(problem)),
    };
    let (back_link, back_name) = match wording {
        Wording::Talent => ("/talent", "Talent"),
        Wording::Location => ("/locations", "Locations"),
    };
    render(FormPage {
        csrf_token: csrf::token(&session).await?,
        title: format!("Blank {}", wording.title().to_lowercase()),
        back_link: back_link.into(),
        back_name: back_name.into(),
        number: None,
        text_html,
        problem,
        metadata: Vec::new(),
    })
}

/// The built-in wording as a file, to start a company's own from.
async fn built_in_wording(
    signed_in: SignedIn,
    Path(kind): Path<String>,
) -> Result<Response, AppError> {
    let wording = Wording::parse(&kind).ok_or(AppError::NotFound)?;
    if !company(&signed_in.access, screen_of(wording), Permission::View) {
        return Err(AppError::Forbidden);
    }
    Ok((
        [
            (
                header::CONTENT_TYPE,
                "text/markdown; charset=utf-8".to_string(),
            ),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{}\"", wording.file_name()),
            ),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
        ],
        wording.built_in(),
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_are_filled_and_escaped() {
        let values = Values::from([("name", "Jane *Doe*".to_string())]);
        assert_eq!(fill("Name: {{ name }}.", &values), "Name: Jane \\*Doe\\*.");
        assert_eq!(fill("Name: {{name}}", &values), "Name: Jane \\*Doe\\*");
    }

    #[test]
    fn empty_fields_print_a_line() {
        let filled = fill("Holder: {{ holder }}", &Values::new());
        assert_eq!(filled, format!("Holder: {}", blank(LINE)));
        assert_eq!(fill("{{ short_line }}", &Values::new()), blank(SHORT_LINE));
    }

    #[test]
    fn covers_is_markdown() {
        let values = Values::from([("covers", "- one\n- two".to_string())]);
        assert_eq!(fill("{{ covers }}", &values), "- one\n- two");
    }

    #[test]
    fn addresses_stay_on_one_line() {
        let values = Values::from([("company_address", "1 Main St\nToronto ON".to_string())]);
        assert_eq!(
            fill("{{ company_address }}", &values),
            "1 Main St, Toronto ON"
        );
    }

    #[test]
    fn unknown_fields_are_left_and_reported() {
        assert_eq!(fill("{{ nmae }} {{", &Values::new()), "{{ nmae }} {{");
        assert_eq!(
            unknown_fields("{{ nmae }} {{ name }} {{ Name }}"),
            vec!["nmae", "Name"]
        );
    }

    #[test]
    fn built_in_wording_uses_only_known_fields() {
        for wording in Wording::ALL {
            assert!(
                unknown_fields(wording.built_in()).is_empty(),
                "{}",
                wording.file_name()
            );
        }
    }

    #[test]
    fn terms_read_well() {
        assert_eq!(term(None), "in perpetuity (it does not expire)");
        assert_eq!(term(Some(24)), "for 2 years from the day it is signed");
        assert_eq!(term(Some(18)), "for 18 months from the day it is signed");
    }
}
