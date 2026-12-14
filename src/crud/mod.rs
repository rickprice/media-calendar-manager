//! The CRUD toolkit: a table described once gives list, export, saved-view, new, edit,
//! archive and checklist-tick pages, all through the same checks.
//!
//! * [`ListResource`] describes a list: its columns (see [`list`]), who may open it and which
//!   rows they may see. That gives the list page, CSV and Excel export, and saved views.
//!   A list with a time column can also show as a week or month grid (see [`grid`]).
//! * [`Resource`] adds a form: its fields (see [`form`]) and its `sqlx::query!` statements.
//!   That gives the new, edit and archive pages, and ticking checklists in Markdown fields.
//!
//! Every write goes through [`write::begin`] (CSRF, access, audit transaction).

pub mod export;
pub mod form;
pub mod grid;
pub mod list;
pub mod macros;
pub mod views;
pub mod write;

use std::{collections::HashMap, future::Future};

use askama::Template;
use axum::{
    extract::{Path, Query, RawQuery, State},
    http::{header, HeaderMap, HeaderValue},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
    Form, Router,
};
use serde::Deserialize;
use serde_json::json;
use sqlx::{PgConnection, PgPool, Postgres, QueryBuilder};
use tower_sessions::Session;
use uuid::Uuid;

use self::{
    export::ExportFormat,
    form::{Adder, Choice, Field, FieldErrors, FormView, Input},
    grid::{Grid, Layout},
    list::{Filter, Kind, ListDef, ListState, Op, Value},
    views::{SavedView, ViewSummary},
    write::Need,
};
use crate::{
    access::{Access, Permission, Scope},
    audit::{self, Event, RequestMeta},
    auth::SignedIn,
    csrf,
    error::{render, AppError},
    markdown::{self, TickError, Ticks},
    tz, AppState,
};

/// Rows on one page of a list.
pub const PAGE_SIZE: i64 = 100;
/// The most rows one week or month grid shows.
pub const GRID_MAX: i64 = 1000;

/// A list of rows: what it shows, and to whom.
pub trait ListResource: Send + Sync + 'static {
    /// Where the list lives, such as `/admin/users`. Rows link to `{ROW_BASE}/{id}`.
    const PATH: &'static str;
    const DEF: &'static ListDef;
    /// Whether rows have their own page.
    const ROW_PAGES: bool = true;
    /// Where row links point: the list's own pages, or another screen's (a report row links
    /// to its video).
    const ROW_BASE: &'static str = Self::PATH;

    /// May this person open the list (and so export it and keep personal views of it)?
    fn can_view(access: &Access) -> bool;

    /// May this person add rows (shows the New button)?
    fn can_insert(_access: &Access) -> bool {
        false
    }

    /// Narrows the rows to those this person may see, by pushing `" AND <condition>"` (with any
    /// values bound). The default leaves every row the list has.
    fn restrict(_access: &Access, _qb: &mut QueryBuilder<Postgres>) {}
}

/// A saved row as its form shows it.
#[derive(Debug, Clone, Default)]
pub struct Record {
    /// The page heading, such as the person's name.
    pub title: String,
    /// Field values as the inputs want them: times as `YYYY-MM-DDTHH:MM` in the viewer's zone.
    pub values: HashMap<String, String>,
}

/// Everything a record page needs, for a table that draws its own page.
pub struct PageContext<'a> {
    pub pool: &'a PgPool,
    pub signed_in: &'a SignedIn,
    pub csrf_token: &'a str,
    pub id: Uuid,
    /// Where the row lives, as stored.
    pub scope: Scope,
    pub record: Record,
    pub form: FormView,
    pub notice: Option<&'static str>,
}

/// A table with a form. Implement the statements with `sqlx::query!`; the toolkit does the
/// checks, the transaction and the pages.
pub trait Resource: ListResource {
    /// One row in words: "user", "group".
    const NOUN: &'static str;
    const FIELDS: &'static [Field];
    /// The archive button's label, or None when rows can't be archived from here.
    const ARCHIVE: Option<&'static str> = Some("Archive");
    /// Pickers that offer a button to add a new row on another table's form and come back
    /// with it picked, such as New talent beside a booking's talent.
    const ADDERS: &'static [Adder] = &[];

    /// What reading or writing a row needs, at `scope`: where the row lives, from
    /// [`Resource::scope`] (a stored row) or [`Resource::insert_scope`] (a new one). Admin
    /// tables leave the default.
    fn need(_permission: Permission, _scope: Scope) -> Need {
        Need::Admin
    }

    /// Where a stored row lives, read from the database: its calendar or channel. None when
    /// there is no live row. Admin and company-wide tables leave the default.
    fn scope(
        _conn: &mut PgConnection,
        _id: Uuid,
    ) -> impl Future<Output = Result<Option<Scope>, sqlx::Error>> + Send {
        async { Ok(Some(Scope::Company)) }
    }

    /// Where a new row would live, from the parent its form picked (looked up in the database,
    /// never taken from the request). None when that parent is gone.
    fn insert_scope(
        _conn: &mut PgConnection,
        _input: &Input,
    ) -> impl Future<Output = Result<Option<Scope>, sqlx::Error>> + Send {
        async { Ok(Some(Scope::Company)) }
    }

    /// The choices for each `Choice` field, narrowed to what this person may see.
    fn choices(
        _conn: &mut PgConnection,
        _access: &Access,
    ) -> impl Future<Output = Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error>> + Send {
        async { Ok(HashMap::new()) }
    }

    /// Values a new form starts with.
    fn new_values(
        _conn: &mut PgConnection,
        _signed_in: &SignedIn,
    ) -> impl Future<Output = Result<HashMap<String, String>, sqlx::Error>> + Send {
        async { Ok(HashMap::new()) }
    }

    /// Fills in what follows from the values a new form already has (from [`Resource::new_values`],
    /// the link that opened it, or the row just added), such as the next position in the
    /// picked video. Any picked choice is one this person may see.
    fn follow_on(
        _conn: &mut PgConnection,
        _values: &mut HashMap<String, String>,
    ) -> impl Future<Output = Result<(), sqlx::Error>> + Send {
        async { Ok(()) }
    }

    /// One live row, or None (missing or archived). Times in `zone`.
    fn load(
        conn: &mut PgConnection,
        id: Uuid,
        zone: &str,
    ) -> impl Future<Output = Result<Option<Record>, sqlx::Error>> + Send;

    fn insert(
        conn: &mut PgConnection,
        input: &Input,
    ) -> impl Future<Output = Result<Uuid, sqlx::Error>> + Send;

    fn update(
        conn: &mut PgConnection,
        id: Uuid,
        input: &Input,
    ) -> impl Future<Output = Result<(), sqlx::Error>> + Send;

    /// Archives (or ends) a live row. False when there was nothing to do.
    fn archive(
        _conn: &mut PgConnection,
        _id: Uuid,
    ) -> impl Future<Output = Result<bool, sqlx::Error>> + Send {
        async { Ok(false) }
    }

    /// Turns a constraint's name into words for the form.
    fn explain(_constraint: &str) -> Option<&'static str> {
        None
    }

    /// A Markdown field's current text, locked for update, for ticking a checklist item.
    fn text(
        _conn: &mut PgConnection,
        _id: Uuid,
        _field: &str,
    ) -> impl Future<Output = Result<Option<String>, sqlx::Error>> + Send {
        async { Ok(None) }
    }

    fn set_text(
        _conn: &mut PgConnection,
        _id: Uuid,
        _field: &str,
        _text: &str,
    ) -> impl Future<Output = Result<(), sqlx::Error>> + Send {
        async { Ok(()) }
    }

    /// Draws the record page. The default shows the form and the archive button; tables with
    /// more on the page (members, permissions) draw their own and include `crud/form.html`.
    fn page(ctx: PageContext<'_>) -> impl Future<Output = Result<Response, AppError>> + Send {
        async move {
            render(RecordPage {
                title: ctx.record.title,
                path: Self::PATH,
                list_title: Self::DEF.title,
                has_diagram: ctx.form.has_diagram(),
                form: ctx.form,
                archive: Self::ARCHIVE
                    .filter(|_| {
                        write::allowed(
                            &ctx.signed_in.access,
                            Self::need(Permission::Delete, ctx.scope),
                        )
                    })
                    .map(|label| (format!("{}/{}/archive", Self::PATH, ctx.id), label)),
                notice: ctx.notice,
                csrf_token: ctx.csrf_token.to_string(),
            })
        }
    }
}

// ===== Templates =====

#[derive(Template)]
#[template(path = "crud/list.html")]
struct ListPage {
    title: &'static str,
    path: &'static str,
    csrf_token: String,
    can_insert: bool,
    headers: Vec<Header>,
    rows: Vec<RowView>,
    state_query: String,
    view_param: String,
    prev_url: Option<String>,
    next_url: Option<String>,
    page: i64,
    views: Vec<ViewOption>,
    current: Option<ViewSummary>,
    changed: bool,
    can_change_current: bool,
    is_admin: bool,
    arrange: Vec<ArrangeColumn>,
    sort_slots: Vec<SortSlot>,
    all_columns: Vec<(&'static str, &'static str)>,
    ops: Vec<(&'static str, &'static str)>,
    filters: Vec<FilterView>,
    notice: Option<&'static str>,
    /// The week or month grid; None for the plain list.
    grid: Option<Grid>,
    /// List / Week / Month, when the list has a time column.
    layouts: Vec<Link>,
    /// Which time column places rows on the grid, when there is a choice.
    date_columns: Vec<Link>,
    /// Earlier, Today, Later on a grid.
    grid_nav: Vec<Link>,
    /// The grid's own URL pairs (layout, date column, day), kept when arranging.
    grid_pairs: Vec<(&'static str, String)>,
}

struct Link {
    label: String,
    url: String,
    current: bool,
}

struct Header {
    label: &'static str,
    sort_url: String,
    arrow: &'static str,
}

struct RowView {
    link: Option<String>,
    cells: Vec<String>,
}

struct ViewOption {
    value: String,
    label: String,
    selected: bool,
}

struct ArrangeColumn {
    key: &'static str,
    label: &'static str,
    shown: bool,
    pos: usize,
}

struct SortSlot {
    n: usize,
    key: &'static str,
    desc: bool,
}

struct FilterView {
    index: usize,
    text: String,
    head: String,
    vals: Vec<String>,
}

#[derive(Template)]
#[template(path = "crud/record.html")]
struct RecordPage {
    title: String,
    path: &'static str,
    list_title: &'static str,
    form: FormView,
    has_diagram: bool,
    archive: Option<(String, &'static str)>,
    notice: Option<&'static str>,
    csrf_token: String,
}

#[derive(Template)]
#[template(path = "crud/new.html")]
struct NewPage {
    path: &'static str,
    list_title: &'static str,
    noun: &'static str,
    form: FormView,
    notice: Option<&'static str>,
    csrf_token: String,
    /// When this form was opened from another one's picker: back to it without adding.
    back: Option<String>,
}

#[derive(Template)]
#[template(path = "markdown_preview.html")]
struct PreviewPage {
    html: String,
    has_diagram: bool,
    csrf_token: String,
}

// ===== Routes =====

/// The list, export and saved-view routes for a list.
pub fn list_routes<R: ListResource>() -> Router<AppState> {
    Router::new()
        .route(R::PATH, get(list_page::<R>))
        .route(&format!("{}/export/{{format}}", R::PATH), get(export::<R>))
        .route(&format!("{}/views", R::PATH), post(save_view::<R>))
        .route(
            &format!("{}/views/{{view_id}}", R::PATH),
            post(change_view::<R>),
        )
}

/// Every route for a table with a form: the list's, plus new, show, save, archive and tick.
pub fn resource_routes<R: Resource>() -> Router<AppState> {
    list_routes::<R>()
        .route(R::PATH, post(create::<R>))
        .route(&format!("{}/new", R::PATH), get(new_page::<R>))
        .route(&format!("{}/new/from", R::PATH), post(new_from::<R>))
        .route(
            &format!("{}/{{id}}", R::PATH),
            get(show::<R>).post(save::<R>),
        )
        .route(&format!("{}/{{id}}/archive", R::PATH), post(archive::<R>))
        .route(&format!("{}/{{id}}/tick", R::PATH), post(tick::<R>))
}

/// The Markdown preview page, for every form's Preview button.
pub fn preview_routes() -> Router<AppState> {
    Router::new().route("/markdown/preview", post(preview))
}

// ===== Lists =====

fn query_pairs(raw: Option<&str>) -> Vec<(String, String)> {
    form_urlencoded::parse(raw.unwrap_or_default().as_bytes())
        .into_owned()
        .collect()
}

fn first<'a>(pairs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    pairs
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

/// The state a list shows, and the saved view it started from.
struct Resolved {
    state: ListState,
    view: Option<SavedView>,
    /// The state differs from the saved view it started from.
    changed: bool,
}

/// `view=<id>` picks a saved view; `view=builtin` the built-in columns; no `view` the person's
/// default. State pairs in the URL (`c`, `s`, `f`, `v`) override the view; `layout` and
/// `date` alone change only how it shows.
async fn resolve<R: ListResource>(
    conn: &mut PgConnection,
    user: Uuid,
    pairs: &[(String, String)],
) -> Result<Resolved, sqlx::Error> {
    let view = match first(pairs, "view") {
        Some("builtin") => None,
        Some(id) => match Uuid::parse_str(id) {
            Ok(id) => views::load(conn, R::DEF, user, id).await?,
            Err(_) => None,
        },
        None => views::default_view(conn, R::DEF, user).await?,
    };
    let explicit = ListState::from_pairs(R::DEF, pairs).or_else(|| {
        first(pairs, "layout").map(|_| {
            view.as_ref()
                .map_or_else(|| R::DEF.built_in(), |v| v.state.clone())
                .layout_from_pairs(R::DEF, pairs)
        })
    });
    let changed = matches!((&explicit, &view), (Some(e), Some(v)) if *e != v.state);
    let state = explicit
        .or_else(|| view.as_ref().map(|v| v.state.clone()))
        .unwrap_or_else(|| R::DEF.built_in());
    Ok(Resolved {
        state,
        view,
        changed,
    })
}

fn view_param(view: &Option<SavedView>, pairs: &[(String, String)]) -> String {
    match (view, first(pairs, "view")) {
        (Some(v), _) => format!("view={}", v.summary.pkid),
        (None, Some("builtin")) => "view=builtin".to_string(),
        _ => String::new(),
    }
}

fn join_query(parts: &[&str]) -> String {
    parts
        .iter()
        .filter(|p| !p.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join("&")
}

/// Raw `f`/`v` filters in order: the head and its values.
fn raw_filters(pairs: &[(String, String)]) -> Vec<(String, Vec<String>)> {
    let mut out: Vec<(String, Vec<String>)> = Vec::new();
    for (k, v) in pairs {
        match k.as_str() {
            "f" => out.push((v.clone(), Vec::new())),
            "v" => {
                if let Some((_, vals)) = out.last_mut() {
                    vals.push(v.clone());
                }
            }
            _ => {}
        }
    }
    out
}

/// Reads the Arrange form (columns shown and their order, sorts, filters to keep and one to
/// add) into a state. The notice says when the new filter didn't fit and was left out.
async fn arranged(
    conn: &mut PgConnection,
    def: &'static ListDef,
    zone: &str,
    pairs: &[(String, String)],
) -> Result<(ListState, Option<&'static str>), sqlx::Error> {
    let mut notice = None;
    let get = |key: &str| first(pairs, key).unwrap_or_default().trim().to_string();

    let mut shown: Vec<(usize, usize, &'static list::Column)> = pairs
        .iter()
        .filter(|(k, _)| k == "show")
        .filter_map(|(_, key)| def.column(key))
        .enumerate()
        .map(|(i, col)| {
            let pos = get(&format!("pos_{}", col.key))
                .parse()
                .unwrap_or(usize::MAX);
            (pos, i, col)
        })
        .collect();
    shown.sort_by_key(|(pos, i, _)| (*pos, *i));
    let mut columns: Vec<&'static list::Column> = Vec::new();
    for (_, _, col) in shown {
        if !columns.iter().any(|c| c.key == col.key) {
            columns.push(col);
        }
    }
    if columns.is_empty() {
        columns = def.built_in().columns;
        notice = Some("Keep at least one column; the usual ones are back.");
    }

    let mut sorts: Vec<(&'static list::Column, bool)> = Vec::new();
    for n in 1..=list::MAX_SORTS {
        if let Some(col) = def.column(&get(&format!("sort{n}"))) {
            if !sorts.iter().any(|(c, _)| c.key == col.key) {
                sorts.push((col, !get(&format!("desc{n}")).is_empty()));
            }
        }
    }

    let dropped: Vec<usize> = pairs
        .iter()
        .filter(|(k, _)| k == "drop")
        .filter_map(|(_, v)| v.parse().ok())
        .collect();
    let mut filters: Vec<Filter> = raw_filters(pairs)
        .iter()
        .enumerate()
        .filter(|(i, _)| !dropped.contains(i))
        .filter_map(|(_, (head, vals))| list::parse_head(def, head, vals))
        .collect();

    let new_col = get("nf_col");
    if !new_col.is_empty() {
        match new_filter(conn, def, zone, &new_col, &get("nf_op"), &get("nf_v1"), &get("nf_v2"))
            .await?
        {
            Some(f) if filters.len() < list::MAX_FILTERS => filters.push(f),
            _ => {
                notice = Some(
                    "That filter didn't fit its column (check the operator and the value), so it was left out.",
                )
            }
        }
    }

    Ok((
        ListState {
            columns,
            sorts,
            filters,
            layout: Layout::List,
            date: None,
        }
        .layout_from_pairs(def, pairs),
        notice,
    ))
}

/// A filter as typed in the Arrange form. Times are read in the viewer's zone and kept in UTC;
/// 'is one of' takes values separated by commas.
async fn new_filter(
    conn: &mut PgConnection,
    def: &'static ListDef,
    zone: &str,
    col: &str,
    op: &str,
    v1: &str,
    v2: &str,
) -> Result<Option<Filter>, sqlx::Error> {
    let (Some(column), Some(op)) = (def.column(col), Op::parse(op)) else {
        return Ok(None);
    };
    let mut raw: Vec<String> = match op {
        Op::IsEmpty | Op::NotEmpty => vec![],
        Op::Between => vec![v1.to_string(), v2.to_string()],
        Op::In => v1
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect(),
        _ => vec![v1.to_string()],
    };
    if column.kind == Kind::Time && !matches!(op, Op::WithinLast | Op::WithinNext) {
        let Some(local) = raw
            .iter()
            .map(|r| tz::parse_local(r))
            .collect::<Option<Vec<_>>>()
        else {
            return Ok(None);
        };
        raw = tz::to_utc(conn, zone, &local)
            .await?
            .into_iter()
            .map(|t| Value::Time(t).to_param())
            .collect();
    }
    if column.kind == Kind::Bool {
        raw = raw
            .into_iter()
            .map(|r| match r.to_lowercase().as_str() {
                "yes" | "true" | "y" | "1" => "true".to_string(),
                "no" | "false" | "n" | "0" => "false".to_string(),
                other => other.to_string(),
            })
            .collect();
    }
    Ok(Filter::parse(column, op, &raw))
}

/// Describes each filter in words, with times in the viewer's zone.
async fn describe_filters(
    conn: &mut PgConnection,
    zone: &str,
    filters: &[Filter],
) -> Result<Vec<String>, sqlx::Error> {
    let times: Vec<_> = filters
        .iter()
        .flat_map(|f| f.vals.iter())
        .filter_map(|v| match v {
            Value::Time(t) => Some(*t),
            _ => None,
        })
        .collect();
    let mut local = tz::to_local(conn, zone, &times).await?.into_iter();
    Ok(filters
        .iter()
        .map(|f| {
            let vals: Vec<String> = f
                .vals
                .iter()
                .map(|v| match v {
                    Value::Time(_) => local
                        .next()
                        .map(|t| t.format(tz::DISPLAY_FORMAT).to_string())
                        .unwrap_or_default(),
                    Value::Bool(true) => "yes".into(),
                    Value::Bool(false) => "no".into(),
                    other => other.to_param(),
                })
                .collect();
            let joined = if f.op == Op::Between {
                vals.join(" and ")
            } else {
                vals.join(", ")
            };
            format!(
                "{} {} {}",
                f.column.label,
                f.op.label(f.column.kind),
                joined
            )
            .trim_end()
            .to_string()
        })
        .collect())
}

fn notice_for(code: Option<&str>) -> Option<&'static str> {
    match code? {
        "saved" => Some("Saved."),
        "created" => Some("Added."),
        "added_another" => Some("Added. Fill in the next one."),
        "picked" => Some("Added and picked below. Finish the form and save it."),
        "archived" => Some("Archived."),
        "ended" => Some("Ended."),
        "nothing" => Some("There was nothing to change."),
        "retired" => Some("Retired: no longer offered for new items."),
        "discarded" => Some("Draft discarded."),
        "view_saved" => Some("View saved."),
        "view_archived" => Some("View removed."),
        "taken" => Some("You already have a view with that name here; pick another."),
        "uploaded" => Some("Uploaded to the NAS."),
        "shoot_uploaded" => Some(
            "Uploaded to the shoot's folder. Add them as assets from Found files.",
        ),
        "shoot_converting" => Some(
            "Received. The video has a variable frame rate, so it is being made constant for \
             Kdenlive; it appears in the shoot's folder as an MP4 when that is done.",
        ),
        "shoot_some_converting" => Some(
            "Uploaded to the shoot's folder. Some video has a variable frame rate and is being \
             made constant for Kdenlive; it appears there as an MP4 when that is done.",
        ),
        "starter_made" => Some(
            "Starter project written in the video's folder, with all its subfolders.",
        ),
        "project_synced" => Some("Assets brought up to date from the Kdenlive project."),
        "project_unreadable" => Some(
            "Couldn't read the Kdenlive project, so its assets were left as they were: see Kdenlive project below.",
        ),
        "project_missing" => Some("This video has no Kdenlive project to sync from."),
        _ => None,
    }
}

async fn list_page<R: ListResource>(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    RawQuery(raw): RawQuery,
) -> Result<Response, AppError> {
    if !R::can_view(&signed_in.access) {
        return Err(AppError::Forbidden);
    }
    let pairs = query_pairs(raw.as_deref());
    let zone = signed_in.user.time_zone.as_str();
    let mut conn = state.pool.acquire().await?;

    if first(&pairs, "arrange").is_some() {
        let (arranged, notice) = arranged(&mut conn, R::DEF, zone, &pairs).await?;
        let view = first(&pairs, "view")
            .map(|v| {
                format!(
                    "view={}",
                    form_urlencoded::byte_serialize(v.as_bytes()).collect::<String>()
                )
            })
            .unwrap_or_default();
        let notice = notice.map(|_| "notice=bad_filter").unwrap_or_default();
        let grid = grid_query(&pairs);
        return Ok(Redirect::to(&format!(
            "{}?{}",
            R::PATH,
            join_query(&[&view, &arranged.to_query(), &grid, notice])
        ))
        .into_response());
    }

    let Resolved {
        state: list_state,
        view,
        changed,
    } = resolve::<R>(&mut conn, signed_in.user.pkid, &pairs).await?;
    let page: i64 = first(&pairs, "page")
        .and_then(|p| p.parse().ok())
        .filter(|p| *p >= 1)
        .unwrap_or(1);

    let shape = GridShape::read(&mut conn, zone, &pairs, &list_state).await?;
    let (mut rows, has_more, mut grid) = match &shape {
        Some(shape) => {
            let grid = shape.fetch::<R>(&mut conn, &signed_in, &list_state).await?;
            (Vec::new(), false, Some(grid))
        }
        None => {
            let qb = list::select(
                R::DEF,
                &list_state,
                zone,
                |qb| R::restrict(&signed_in.access, qb),
                PAGE_SIZE + 1,
                (page - 1) * PAGE_SIZE,
            );
            let rows = list::fetch(&mut conn, qb, &list_state).await?;
            let has_more = rows.len() as i64 > PAGE_SIZE;
            (rows, has_more, None)
        }
    };
    rows.truncate(PAGE_SIZE as usize);

    let menu = views::menu(&mut conn, R::DEF.code, signed_in.user.pkid).await?;
    let descriptions = describe_filters(&mut conn, zone, &list_state.filters).await?;
    let list_today = match &shape {
        Some(shape) => shape.today,
        None => today(&mut conn, zone).await?,
    };
    drop(conn);

    let view_q = view_param(&view, &pairs);
    let state_query = list_state.to_query();
    let base = join_query(&[&view_q, &state_query]);
    let page_url = |p: i64| format!("{}?{}", R::PATH, join_query(&[&base, &format!("page={p}")]));

    let headers = list_state
        .columns
        .iter()
        .map(|col| {
            let current = list_state.sorts.first().filter(|(c, _)| c.key == col.key);
            let sorted = ListState {
                sorts: vec![(*col, matches!(current, Some((_, false))))],
                ..list_state.clone()
            };
            Header {
                label: col.label,
                sort_url: format!("{}?{}", R::PATH, join_query(&[&view_q, &sorted.to_query()])),
                arrow: match current {
                    Some((_, false)) => " ▲",
                    Some((_, true)) => " ▼",
                    None => "",
                },
            }
        })
        .collect();

    let grid_url = |layout: Layout, date: &str, at: chrono::NaiveDate| {
        let shown = list_state.clone().with_layout(R::DEF, layout, Some(date));
        let at = if layout == Layout::List {
            String::new()
        } else {
            encode(&[("at", at.format("%Y-%m-%d").to_string())])
        };
        format!(
            "{}?{}",
            R::PATH,
            join_query(&[&view_q, &shown.to_query(), &at])
        )
    };
    let time_columns: Vec<&'static list::Column> = R::DEF
        .columns
        .iter()
        .filter(|c| c.kind == Kind::Time)
        .collect();
    let (layout, date_key, anchor) = match &shape {
        Some(s) => (s.layout, s.column.key, s.anchor),
        None => (
            Layout::List,
            list_state.date_or_default(R::DEF).map_or("", |c| c.key),
            list_today,
        ),
    };
    if let Some(grid) = grid.as_mut() {
        let totals = std::mem::take(&mut grid.totals);
        grid.limit_month(
            layout,
            |day| totals.get(&day).copied().unwrap_or(0),
            |day| grid_url(Layout::Week, date_key, day),
        );
    }
    let layouts = if time_columns.is_empty() {
        Vec::new()
    } else {
        Layout::ALL
            .into_iter()
            .map(|l| Link {
                label: l.label().to_string(),
                url: grid_url(l, date_key, anchor),
                current: l == layout,
            })
            .collect()
    };
    let (date_columns, grid_nav, grid_pairs) = match &shape {
        Some(shape) => {
            let (prev, next) = layout.steps(anchor);
            (
                if time_columns.len() > 1 {
                    time_columns
                        .iter()
                        .map(|c| Link {
                            label: c.label.to_string(),
                            url: grid_url(layout, c.key, anchor),
                            current: c.key == date_key,
                        })
                        .collect()
                } else {
                    Vec::new()
                },
                [("Earlier", prev), ("Today", shape.today), ("Later", next)]
                    .into_iter()
                    .map(|(label, at)| Link {
                        label: label.to_string(),
                        url: grid_url(layout, date_key, at),
                        current: false,
                    })
                    .collect(),
                vec![
                    ("layout", layout.code().to_string()),
                    ("date", date_key.to_string()),
                    ("at", anchor.format("%Y-%m-%d").to_string()),
                ],
            )
        }
        None => (Vec::new(), Vec::new(), Vec::new()),
    };

    let current_id = view.as_ref().map(|v| v.summary.pkid);
    let mut view_options = vec![ViewOption {
        value: "builtin".into(),
        label: "Built-in columns".into(),
        selected: view.is_none(),
    }];
    view_options.extend(menu.iter().map(|v| ViewOption {
        value: v.pkid.to_string(),
        label: format!(
            "{}{}{}",
            v.name,
            if v.shared { " (shared)" } else { "" },
            if v.is_default { " — default" } else { "" }
        ),
        selected: Some(v.pkid) == current_id,
    }));

    let is_admin = signed_in.access.is_admin();
    let mut arrange: Vec<ArrangeColumn> = list_state
        .columns
        .iter()
        .enumerate()
        .map(|(i, c)| ArrangeColumn {
            key: c.key,
            label: c.label,
            shown: true,
            pos: i + 1,
        })
        .collect();
    let shown_count = arrange.len();
    arrange.extend(
        R::DEF
            .columns
            .iter()
            .filter(|c| !list_state.columns.iter().any(|s| s.key == c.key))
            .enumerate()
            .map(|(i, c)| ArrangeColumn {
                key: c.key,
                label: c.label,
                shown: false,
                pos: shown_count + i + 1,
            }),
    );

    render(ListPage {
        title: R::DEF.title,
        path: R::PATH,
        csrf_token: csrf::token(&session).await?,
        can_insert: R::can_insert(&signed_in.access),
        headers,
        rows: rows
            .into_iter()
            .map(|row| RowView {
                link: R::ROW_PAGES.then(|| format!("{}/{}", R::ROW_BASE, row.id)),
                cells: row.cells.iter().map(list::Cell::display).collect(),
            })
            .collect(),
        state_query,
        view_param: view_q.clone(),
        prev_url: (page > 1).then(|| page_url(page - 1)),
        next_url: has_more.then(|| page_url(page + 1)),
        page,
        views: view_options,
        can_change_current: view
            .as_ref()
            .is_some_and(|v| !v.summary.shared || is_admin),
        current: view.map(|v| v.summary),
        changed,
        is_admin,
        arrange,
        sort_slots: (1..=list::MAX_SORTS)
            .map(|n| SortSlot {
                n,
                key: list_state.sorts.get(n - 1).map(|(c, _)| c.key).unwrap_or(""),
                desc: list_state.sorts.get(n - 1).is_some_and(|(_, d)| *d),
            })
            .collect(),
        all_columns: R::DEF.columns.iter().map(|c| (c.key, c.label)).collect(),
        ops: Op::ALL
            .iter()
            .map(|op| (op.code(), op.label(Kind::Text)))
            .map(|(code, label)| match code {
                "lt" => (code, "before / less than"),
                "le" => (code, "on or before / at most"),
                "gt" => (code, "after / more than"),
                "ge" => (code, "on or after / at least"),
                _ => (code, label),
            })
            .collect(),
        filters: list_state
            .filters
            .iter()
            .zip(descriptions)
            .enumerate()
            .map(|(index, (f, text))| FilterView {
                index,
                text,
                head: f.head(),
                vals: f.params(),
            })
            .collect(),
        notice: match first(&pairs, "notice") {
            Some("bad_filter") => Some(
                "That filter didn't fit its column (check the operator and the value), so it was left out.",
            ),
            other => notice_for(other),
        },
        grid,
        layouts,
        date_columns,
        grid_nav,
        grid_pairs,
    })
}

fn encode(pairs: &[(&str, String)]) -> String {
    let mut out = form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        out.append_pair(k, v);
    }
    out.finish()
}

/// The day a grid shows, from a URL, to carry through a redirect. (The layout and its date
/// column are part of the list's state.)
fn grid_query(pairs: &[(String, String)]) -> String {
    let kept: Vec<(&str, String)> = ["at"]
        .into_iter()
        .filter_map(|k| first(pairs, k).map(|v| (k, v.to_string())))
        .collect();
    encode(&kept)
}

/// Today in `zone`.
async fn today(conn: &mut PgConnection, zone: &str) -> Result<chrono::NaiveDate, sqlx::Error> {
    Ok(tz::to_local(conn, zone, &[chrono::Utc::now()])
        .await?
        .first()
        .map_or_else(|| chrono::Utc::now().date_naive(), |t| t.date()))
}

/// A list whose state is a week or month, around `at=YYYY-MM-DD` in the URL (today when
/// absent).
struct GridShape {
    layout: Layout,
    column: &'static list::Column,
    anchor: chrono::NaiveDate,
    today: chrono::NaiveDate,
}

impl GridShape {
    /// None for the plain list, or a list with no time column.
    async fn read(
        conn: &mut PgConnection,
        zone: &str,
        pairs: &[(String, String)],
        state: &ListState,
    ) -> Result<Option<GridShape>, sqlx::Error> {
        let layout = state.layout;
        let Some(column) = state.date.filter(|_| layout != Layout::List) else {
            return Ok(None);
        };
        let today = today(conn, zone).await?;
        let anchor = first(pairs, "at")
            .and_then(|a| chrono::NaiveDate::parse_from_str(a, "%Y-%m-%d").ok())
            .unwrap_or(today);
        Ok(Some(GridShape {
            layout,
            column,
            anchor,
            today,
        }))
    }

    /// The rows on the grid's days, with the view's filters and the viewer's access, laid
    /// out by the date column. Each item reads the row's other shown columns.
    async fn fetch<R: ListResource>(
        &self,
        conn: &mut PgConnection,
        signed_in: &SignedIn,
        state: &ListState,
    ) -> Result<Grid, sqlx::Error> {
        let zone = signed_in.user.time_zone.as_str();
        let (start, end) = self.layout.span(self.anchor);
        let mut columns = vec![self.column];
        columns.extend(state.columns.iter().filter(|c| c.key != self.column.key));
        let grid_state = ListState {
            columns,
            sorts: vec![(self.column, false)],
            filters: state.filters.clone(),
            layout: Layout::List,
            date: None,
        };
        let restrict = |qb: &mut QueryBuilder<Postgres>| {
            R::restrict(&signed_in.access, qb);
            list::push_local_days(qb, self.column, zone, start, end);
        };
        // A month draws a few rows per day: the database picks them and counts the rest.
        let mut rows: Vec<(list::Row, i64)> = if self.layout == Layout::Month {
            let qb = list::select_by_day(
                R::DEF,
                &grid_state,
                zone,
                restrict,
                grid::MONTH_ITEMS_PER_DAY as i64,
                GRID_MAX + 1,
            );
            list::fetch_by_day(conn, qb, &grid_state).await?
        } else {
            let qb = list::select(R::DEF, &grid_state, zone, restrict, GRID_MAX + 1, 0);
            list::fetch(conn, qb, &grid_state)
                .await?
                .into_iter()
                .map(|row| (row, 0))
                .collect()
        };
        let capped = rows.len() as i64 > GRID_MAX;
        rows.truncate(GRID_MAX as usize);
        let mut totals = HashMap::new();
        let items = rows.into_iter().filter_map(|(row, total)| {
            let Some(list::Cell::Time(Some(at))) = row.cells.first() else {
                return None;
            };
            totals.insert(at.date(), total);
            let text = row.cells[1..]
                .iter()
                .map(list::Cell::display)
                .filter(|t| !t.is_empty())
                .collect::<Vec<_>>()
                .join(" · ");
            Some((
                at.date(),
                grid::Item {
                    time: at.format("%H:%M").to_string(),
                    text: if text.is_empty() {
                        "(open)".into()
                    } else {
                        text
                    },
                    link: R::ROW_PAGES.then(|| format!("{}/{}", R::ROW_BASE, row.id)),
                    done: false,
                },
            ))
        });
        let mut grid = Grid::build(self.layout, self.anchor, self.today, items);
        grid.capped = capped;
        grid.totals = totals;
        Ok(grid)
    }
}

async fn export<R: ListResource>(
    State(state): State<AppState>,
    signed_in: SignedIn,
    meta: RequestMeta,
    Path(format): Path<String>,
    RawQuery(raw): RawQuery,
) -> Result<Response, AppError> {
    // Exporting is part of view access, not a permission of its own (Q53).
    if !R::can_view(&signed_in.access) {
        return Err(AppError::Forbidden);
    }
    let format = ExportFormat::parse(&format).ok_or(AppError::BadRequest)?;
    let pairs = query_pairs(raw.as_deref());
    let zone = signed_in.user.time_zone.as_str();
    let mut conn = state.pool.acquire().await?;
    let list_state = resolve::<R>(&mut conn, signed_in.user.pkid, &pairs)
        .await?
        .state;
    let qb = list::select(
        R::DEF,
        &list_state,
        zone,
        |qb| R::restrict(&signed_in.access, qb),
        export::MAX_ROWS,
        0,
    );
    let rows = list::fetch(&mut conn, qb, &list_state).await?;
    drop(conn);

    let body = match format {
        ExportFormat::Csv => export::csv(&list_state, &rows).map_err(|err| {
            tracing::error!(error = %err, "csv export failed");
            AppError::Internal
        })?,
        ExportFormat::Xlsx => export::xlsx(R::DEF.title, &list_state, &rows).map_err(|err| {
            tracing::error!(error = %err, "xlsx export failed");
            AppError::Internal
        })?,
    };

    // Exports are written to the audit log: the list, the view's columns, sort and filters,
    // and how many rows went out.
    let mut tx = audit::begin(&state.pool, Some(signed_in.user.pkid), &meta).await?;
    audit::record(
        &mut tx,
        &meta,
        Event {
            action: match format {
                ExportFormat::Csv => "export.csv",
                ExportFormat::Xlsx => "export.xlsx",
            },
            actor: Some(signed_in.user.pkid),
            user: None,
            details: json!({
                "list": R::DEF.code,
                "columns": list_state.columns.iter().map(|c| c.key).collect::<Vec<_>>(),
                "sort": list_state.sorts.iter()
                    .map(|(c, d)| if *d { format!("-{}", c.key) } else { c.key.to_string() })
                    .collect::<Vec<_>>(),
                "filters": list_state.filters.iter()
                    .map(|f| json!({ "column": f.column.key, "op": f.op.code(), "vals": f.params() }))
                    .collect::<Vec<_>>(),
                "rows": rows.len(),
                "capped": rows.len() as i64 >= export::MAX_ROWS,
            }),
        },
    )
    .await?;
    tx.commit().await?;

    let filename = format!(
        "{}-{}.{}",
        R::DEF.code,
        chrono::Utc::now().format("%Y%m%d-%H%M"),
        format.extension()
    );
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(format.content_type()),
    );
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&format!("attachment; filename=\"{filename}\""))
            .map_err(|_| AppError::Internal)?,
    );
    Ok((headers, body).into_response())
}

#[derive(Debug, Deserialize)]
struct SaveViewForm {
    csrf_token: String,
    name: String,
    /// The list's state as a query string.
    state: String,
    #[serde(default)]
    shared: Option<String>,
    #[serde(default)]
    make_default: Option<String>,
}

async fn save_view<R: ListResource>(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Form(form): Form<SaveViewForm>,
) -> Result<Response, AppError> {
    let shared = form.shared.is_some();
    // Shared views are kept by admins; anyone who can open the list keeps their own.
    let need = if shared {
        Need::Admin
    } else {
        Need::OwnList {
            may_open: R::can_view(&signed_in.access),
        }
    };
    let mut tx = write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        &form.csrf_token,
        need,
    )
    .await?;
    let pairs = query_pairs(Some(&form.state));
    let list_state = ListState::from_pairs(R::DEF, &pairs).unwrap_or_else(|| R::DEF.built_in());
    let name = form.name.trim();
    if name.is_empty() || name.chars().count() > 100 {
        return Ok(
            Redirect::to(&format!("{}?{}&notice=taken", R::PATH, form.state)).into_response(),
        );
    }
    let owner = (!shared).then_some(signed_in.user.pkid);
    let id = match views::create(&mut tx, R::DEF.code, owner, name, &list_state).await {
        Ok(id) => id,
        Err(err) if write::refusal_message(&err, |_| None).is_some() => {
            return Ok(Redirect::to(&format!(
                "{}?{}",
                R::PATH,
                join_query(&[&list_state.to_query(), "notice=taken"])
            ))
            .into_response());
        }
        Err(err) => return Err(err.into()),
    };
    if form.make_default.is_some() {
        views::set_default(&mut tx, id, true).await?;
    }
    tx.commit().await?;
    Ok(Redirect::to(&format!("{}?view={id}&notice=view_saved", R::PATH)).into_response())
}

#[derive(Debug, Deserialize)]
struct ChangeViewForm {
    csrf_token: String,
    /// "update", "default", "undefault" or "archive".
    action: String,
    #[serde(default)]
    state: String,
}

async fn change_view<R: ListResource>(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(view_id): Path<Uuid>,
    Form(form): Form<ChangeViewForm>,
) -> Result<Response, AppError> {
    let shared = {
        let mut conn = state.pool.acquire().await?;
        views::shared(&mut conn, R::DEF.code, signed_in.user.pkid, view_id).await?
    }
    .ok_or(AppError::NotFound)?;
    let need = if shared {
        Need::Admin
    } else {
        Need::OwnList {
            may_open: R::can_view(&signed_in.access),
        }
    };
    let mut tx = write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        &form.csrf_token,
        need,
    )
    .await?;
    let notice = match form.action.as_str() {
        "update" => {
            let pairs = query_pairs(Some(&form.state));
            let list_state = ListState::from_pairs(R::DEF, &pairs).ok_or(AppError::BadRequest)?;
            views::update(&mut tx, view_id, &list_state).await?;
            "view_saved"
        }
        "default" => {
            views::set_default(&mut tx, view_id, true).await?;
            "saved"
        }
        "undefault" => {
            views::set_default(&mut tx, view_id, false).await?;
            "saved"
        }
        "archive" => {
            views::archive(&mut tx, view_id).await?;
            tx.commit().await?;
            return Ok(
                Redirect::to(&format!("{}?view=builtin&notice=view_archived", R::PATH))
                    .into_response(),
            );
        }
        _ => return Err(AppError::BadRequest),
    };
    tx.commit().await?;
    Ok(Redirect::to(&format!("{}?view={view_id}&notice={notice}", R::PATH)).into_response())
}

// ===== Records =====

/// The new form. The link that opens it may fill in fields by name, such as
/// `/segments/new?video_id=<id>` from a video's page; a pick that isn't one of this person's
/// choices is left empty. Nothing here is trusted: saving checks access again.
async fn new_page<R: Resource>(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    RawQuery(raw): RawQuery,
) -> Result<Response, AppError> {
    if !R::can_insert(&signed_in.access) {
        return Err(AppError::Forbidden);
    }
    let pairs = query_pairs(raw.as_deref());
    let mut conn = state.pool.acquire().await?;
    let choices = R::choices(&mut conn, &signed_in.access).await?;
    let mut values = R::new_values(&mut conn, &signed_in).await?;
    if returned(&pairs) {
        // Back from adding a pick: the form exactly as it was left, with the new pick.
        values.extend(returned_values(R::FIELDS, &choices, &pairs));
    } else {
        values.extend(prefill(R::FIELDS, &choices, &pairs));
        R::follow_on(&mut conn, &mut values).await?;
    }
    drop(conn);
    let csrf_token = csrf::token(&session).await?;
    let mut form = form::view(
        R::FIELDS,
        &values,
        &FieldErrors::new(),
        &choices,
        R::PATH.to_string(),
        "Add",
        &csrf_token,
        None,
    );
    form.add_another = true;
    form.offer_adds(R::ADDERS, &signed_in.access, &format!("{}/new", R::PATH));
    render(NewPage {
        path: R::PATH,
        list_title: R::DEF.title,
        noun: R::NOUN,
        form,
        notice: notice_for(first(&pairs, "notice")),
        csrf_token,
        back: None,
    })
}

/// True when the link is the way back from adding a pick on another form.
fn returned(pairs: &[(String, String)]) -> bool {
    first(pairs, "returned").is_some()
}

/// The values a form had when its New button was pressed, plus the new pick: like
/// [`prefill`], but a checkbox missing from the link was left unticked.
fn returned_values(
    fields: &[Field],
    choices: &HashMap<&'static str, Vec<Choice>>,
    pairs: &[(String, String)],
) -> Vec<(String, String)> {
    let mut values = prefill(fields, choices, pairs);
    for field in fields.iter().filter(|f| f.kind == form::FieldKind::Bool) {
        if first(pairs, field.name).is_none() {
            values.push((field.name.to_string(), String::new()));
        }
    }
    values
}

/// Where a new row goes once it is saved, when its form was opened from another form's New
/// button: back to that form (its own new or edit page, never another site), as it was left,
/// with the new row picked. Everything here came from the browser, so it is only ever a link
/// to a page of ours that checks access again.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Back {
    /// That form's page, such as `/talent-bookings/new` or `/appointments/<id>`.
    to: String,
    /// Its picker the new row fills, such as `talent_id`.
    field: String,
    /// What that form held, as a query string.
    carry: String,
}

impl Back {
    fn new(to: &str, field: &str, carry: &str) -> Option<Back> {
        let local_path = to.starts_with('/')
            && !to.starts_with("//")
            && to
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_'));
        let plain_name = !field.is_empty()
            && field
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
        (local_path && plain_name).then(|| Back {
            to: to.to_string(),
            field: field.to_string(),
            carry: carry.to_string(),
        })
    }

    /// From the hidden inputs a new form carries.
    fn from_form(raw: &HashMap<String, String>) -> Option<Back> {
        Back::new(
            raw.get("back_to")?,
            raw.get("back_field")?,
            raw.get("back_carry")
                .map(String::as_str)
                .unwrap_or_default(),
        )
    }

    fn hidden(&self) -> Vec<(String, String)> {
        vec![
            ("back_to".into(), self.to.clone()),
            ("back_field".into(), self.field.clone()),
            ("back_carry".into(), self.carry.clone()),
        ]
    }

    /// The link back, with `added` picked when it was saved.
    fn url(&self, added: Option<Uuid>) -> String {
        let mut query = form_urlencoded::Serializer::new(String::new());
        for (name, value) in form_urlencoded::parse(self.carry.as_bytes()) {
            if !matches!(name.as_ref(), "returned" | "notice") && name != self.field {
                query.append_pair(&name, &value);
            }
        }
        query.append_pair("returned", "1");
        if let Some(id) = added {
            query.append_pair(&self.field, &id.to_string());
            query.append_pair("notice", "picked");
        }
        format!("{}?{}", self.to, query.finish())
    }
}

/// A posted form as a query string, without its token and buttons.
fn carry_query(raw: &HashMap<String, String>) -> String {
    let mut names: Vec<&String> = raw.keys().collect();
    names.sort();
    let mut query = form_urlencoded::Serializer::new(String::new());
    for name in names {
        if !matches!(
            name.as_str(),
            "csrf_token"
                | "add_another"
                | "preview_field"
                | "back_to"
                | "back_field"
                | "back_carry"
        ) {
            query.append_pair(name, &raw[name]);
        }
    }
    query.finish()
}

#[derive(Debug, Deserialize)]
struct FromQuery {
    back_to: String,
    field: String,
}

/// A new form opened by another form's New button, which posts that form as it stands (so
/// nothing typed there is lost). Adding here goes back to it with the new row picked.
async fn new_from<R: Resource>(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    Query(query): Query<FromQuery>,
    Form(raw): Form<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let token = raw.get("csrf_token").cloned().unwrap_or_default();
    csrf::verify(&session, &token).await?;
    if !R::can_insert(&signed_in.access) {
        return Err(AppError::Forbidden);
    }
    let carry = carry_query(&raw);
    let back = Back::new(&query.back_to, &query.field, &carry).ok_or(AppError::BadRequest)?;
    let mut conn = state.pool.acquire().await?;
    let choices = R::choices(&mut conn, &signed_in.access).await?;
    let mut values = R::new_values(&mut conn, &signed_in).await?;
    R::follow_on(&mut conn, &mut values).await?;
    drop(conn);
    let mut form = form::view(
        R::FIELDS,
        &values,
        &FieldErrors::new(),
        &choices,
        R::PATH.to_string(),
        "Add",
        &token,
        None,
    );
    form.hidden = back.hidden();
    render(NewPage {
        path: R::PATH,
        list_title: R::DEF.title,
        noun: R::NOUN,
        form,
        notice: Some("Saving this takes you back to the form you were filling in, with it picked."),
        csrf_token: token,
        back: Some(back.url(None)),
    })
}

/// The values in a new form's link that name one of its fields. A pick must be one of the
/// choices offered, so a link can't put anything on the form that the person couldn't pick.
fn prefill(
    fields: &[Field],
    choices: &HashMap<&'static str, Vec<Choice>>,
    pairs: &[(String, String)],
) -> Vec<(String, String)> {
    fields
        .iter()
        .filter_map(|field| {
            let value = first(pairs, field.name)?;
            let allowed = field.kind != form::FieldKind::Choice
                || choices
                    .get(field.name)
                    .is_some_and(|list| list.iter().any(|c| c.value == value));
            allowed.then(|| (field.name.to_string(), value.to_string()))
        })
        .collect()
}

/// Where "Add and add another" goes: a fresh new form that keeps the picks just made (the
/// video, the kind), so the next one only needs its own details.
fn add_another_url(path: &str, fields: &[Field], raw: &HashMap<String, String>) -> String {
    let mut query = form_urlencoded::Serializer::new(String::new());
    for field in fields.iter().filter(|f| f.kind == form::FieldKind::Choice) {
        if let Some(value) = raw.get(field.name).filter(|v| !v.is_empty()) {
            query.append_pair(field.name, value);
        }
    }
    query.append_pair("notice", "added_another");
    format!("{path}/new?{}", query.finish())
}

/// Reads a posted form; Err is the form to show again.
async fn read_input<R: Resource>(
    pool: &PgPool,
    signed_in: &SignedIn,
    raw: &HashMap<String, String>,
) -> Result<
    (
        Result<Input, FieldErrors>,
        HashMap<&'static str, Vec<Choice>>,
    ),
    AppError,
> {
    let mut conn = pool.acquire().await?;
    let choices = R::choices(&mut conn, &signed_in.access).await?;
    let input = form::read(
        &mut conn,
        &signed_in.user.time_zone,
        R::FIELDS,
        raw,
        &choices,
    )
    .await?;
    Ok((input, choices))
}

async fn create<R: Resource>(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Form(raw): Form<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let token = raw.get("csrf_token").cloned().unwrap_or_default();
    csrf::verify(&session, &token).await?;
    if !R::can_insert(&signed_in.access) {
        return Err(AppError::Forbidden);
    }
    let (input, choices) = read_input::<R>(&state.pool, &signed_in, &raw).await?;
    let back = Back::from_form(&raw);
    let again = |errors: FieldErrors, message: Option<String>| {
        let mut form = form::view(
            R::FIELDS,
            &raw,
            &errors,
            &choices,
            R::PATH.to_string(),
            "Add",
            &token,
            None,
        );
        form.error = message;
        match &back {
            // Opened from another form: adding one goes back there, so no "add another",
            // and no detour from this form to a third.
            Some(back) => form.hidden = back.hidden(),
            None => {
                form.add_another = true;
                form.offer_adds(R::ADDERS, &signed_in.access, &format!("{}/new", R::PATH));
            }
        }
        render(NewPage {
            path: R::PATH,
            list_title: R::DEF.title,
            noun: R::NOUN,
            form,
            notice: None,
            csrf_token: token.clone(),
            back: back.as_ref().map(|b| b.url(None)),
        })
    };
    let input = match input {
        Ok(input) => input,
        Err(errors) => return again(errors, None),
    };
    let scope = {
        let mut conn = state.pool.acquire().await?;
        R::insert_scope(&mut conn, &input).await?
    };
    let Some(scope) = scope else {
        return again(
            FieldErrors::new(),
            Some("Something picked on the form is no longer there.".to_string()),
        );
    };
    let mut tx = write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        &token,
        R::need(Permission::Insert, scope),
    )
    .await?;
    let result = async {
        let id = R::insert(&mut tx, &input).await?;
        tx.commit().await?;
        Ok::<_, sqlx::Error>(id)
    }
    .await;
    match result {
        Ok(id) => Ok(Redirect::to(&match &back {
            Some(back) => back.url(Some(id)),
            None if raw.get("add_another").is_some_and(|v| v == "true") => {
                add_another_url(R::PATH, R::FIELDS, &raw)
            }
            None => format!("{}/{id}?notice=created", R::PATH),
        })
        .into_response()),
        Err(err) => match write::refusal_message(&err, R::explain) {
            Some(message) => again(FieldErrors::new(), Some(message)),
            None => Err(err.into()),
        },
    }
}

async fn show<R: Resource>(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    Path(id): Path<Uuid>,
    RawQuery(raw): RawQuery,
) -> Result<Response, AppError> {
    let csrf_token = csrf::token(&session).await?;
    let pairs = query_pairs(raw.as_deref());
    draw_record::<R>(
        &state.pool,
        &signed_in,
        &csrf_token,
        id,
        notice_for(first(&pairs, "notice")),
        None,
        returned(&pairs).then_some(pairs.as_slice()),
    )
    .await
}

/// Draws a record's page, with a notice on top or a message on its form. Extra actions on a
/// record page (adding a member, ending a role) use this to show a refusal in words.
pub async fn record_page<R: Resource>(
    pool: &PgPool,
    signed_in: &SignedIn,
    csrf_token: &str,
    id: Uuid,
    notice: Option<&'static str>,
    error: Option<String>,
) -> Result<Response, AppError> {
    draw_record::<R>(pool, signed_in, csrf_token, id, notice, error, None).await
}

/// [`record_page`], with the form as it was left before adding a pick (`returned`), unsaved.
async fn draw_record<R: Resource>(
    pool: &PgPool,
    signed_in: &SignedIn,
    csrf_token: &str,
    id: Uuid,
    notice: Option<&'static str>,
    error: Option<String>,
    returned: Option<&[(String, String)]>,
) -> Result<Response, AppError> {
    if !R::can_view(&signed_in.access) {
        return Err(AppError::Forbidden);
    }
    let mut conn = pool.acquire().await?;
    let scope = R::scope(&mut conn, id).await?.ok_or(AppError::NotFound)?;
    if !write::allowed(&signed_in.access, R::need(Permission::View, scope)) {
        return Err(AppError::Forbidden);
    }
    let record = R::load(&mut conn, id, &signed_in.user.time_zone)
        .await?
        .ok_or(AppError::NotFound)?;
    let choices = R::choices(&mut conn, &signed_in.access).await?;
    drop(conn);
    let url = format!("{}/{id}", R::PATH);
    let tick_url = format!("{url}/tick");
    let mut values = record.values.clone();
    if let Some(pairs) = returned {
        values.extend(returned_values(R::FIELDS, &choices, pairs));
    }
    let mut form = form::view(
        R::FIELDS,
        &values,
        &FieldErrors::new(),
        &choices,
        url.clone(),
        "Save",
        csrf_token,
        // Unsaved values can't be ticked.
        returned.is_none().then_some(tick_url.as_str()),
    );
    form.error = error;
    form.offer_adds(R::ADDERS, &signed_in.access, &url);
    R::page(PageContext {
        pool,
        signed_in,
        csrf_token,
        id,
        scope,
        record,
        form,
        notice,
    })
    .await
}

/// After an extra action on a record page: back to the page with a notice, or the page again
/// with the database's refusal in words. Any other error is a real failure.
pub async fn after_action<R: Resource>(
    pool: &PgPool,
    signed_in: &SignedIn,
    csrf_token: &str,
    id: Uuid,
    result: Result<(), sqlx::Error>,
    explain: impl Fn(&str) -> Option<&'static str>,
) -> Result<Response, AppError> {
    match result {
        Ok(()) => Ok(Redirect::to(&format!("{}/{id}?notice=saved", R::PATH)).into_response()),
        Err(err) => match write::refusal_message(&err, explain) {
            Some(message) => {
                record_page::<R>(pool, signed_in, csrf_token, id, None, Some(message)).await
            }
            None => Err(err.into()),
        },
    }
}

async fn save<R: Resource>(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    Form(raw): Form<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let token = raw.get("csrf_token").cloned().unwrap_or_default();
    let scope = stored_scope::<R>(&state.pool, id).await?;
    let mut tx = write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        &token,
        R::need(Permission::Modify, scope),
    )
    .await?;
    let (input, choices) = read_input::<R>(&state.pool, &signed_in, &raw).await?;
    let record = {
        let mut conn = state.pool.acquire().await?;
        R::load(&mut conn, id, &signed_in.user.time_zone).await?
    }
    .ok_or(AppError::NotFound)?;
    let url = format!("{}/{id}", R::PATH);
    let again = |errors: FieldErrors, message: Option<String>, record: Record| {
        let mut form = form::view(
            R::FIELDS,
            &raw,
            &errors,
            &choices,
            url.clone(),
            "Save",
            &token,
            None,
        );
        form.error = message;
        form.offer_adds(R::ADDERS, &signed_in.access, &url);
        R::page(PageContext {
            pool: &state.pool,
            signed_in: &signed_in,
            csrf_token: &token,
            id,
            scope,
            record,
            form,
            notice: None,
        })
    };
    let input = match input {
        Ok(input) => input,
        Err(errors) => return again(errors, None, record).await,
    };
    let result = async {
        R::update(&mut tx, id, &input).await?;
        tx.commit().await
    }
    .await;
    match result {
        Ok(()) => Ok(Redirect::to(&format!("{url}?notice=saved")).into_response()),
        Err(err) => match write::refusal_message(&err, R::explain) {
            Some(message) => again(FieldErrors::new(), Some(message), record).await,
            None => Err(err.into()),
        },
    }
}

/// Where a stored row lives, for the access check before changing it. A row that is gone (or
/// archived) is not found.
pub async fn stored_scope<R: Resource>(pool: &PgPool, id: Uuid) -> Result<Scope, AppError> {
    let mut conn = pool.acquire().await?;
    R::scope(&mut conn, id).await?.ok_or(AppError::NotFound)
}

#[derive(Debug, Deserialize)]
pub struct CsrfOnly {
    pub csrf_token: String,
}

async fn archive<R: Resource>(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    Form(form): Form<CsrfOnly>,
) -> Result<Response, AppError> {
    if R::ARCHIVE.is_none() {
        return Err(AppError::NotFound);
    }
    let scope = stored_scope::<R>(&state.pool, id).await?;
    let mut tx = write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        &form.csrf_token,
        R::need(Permission::Delete, scope),
    )
    .await?;
    let result = async {
        let done = R::archive(&mut tx, id).await?;
        tx.commit().await?;
        Ok::<_, sqlx::Error>(done)
    }
    .await;
    match result {
        Ok(true) => Ok(Redirect::to(&format!("{}?notice=archived", R::PATH)).into_response()),
        Ok(false) => Ok(Redirect::to(&format!("{}/{id}?notice=nothing", R::PATH)).into_response()),
        Err(err) => match write::refusal_message(&err, R::explain) {
            Some(_) => {
                Ok(Redirect::to(&format!("{}/{id}?notice=nothing", R::PATH)).into_response())
            }
            None => Err(err.into()),
        },
    }
}

#[derive(Debug, Deserialize)]
struct TickQuery {
    field: String,
}

#[derive(Debug, Deserialize)]
struct TickForm {
    csrf_token: String,
    line: usize,
    version: String,
}

/// Ticks or unticks one checklist item in a Markdown field and sends back the new checkbox.
/// Refused (409) if the line changed since the page was drawn.
async fn tick<R: Resource>(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    Query(query): Query<TickQuery>,
    Form(form): Form<TickForm>,
) -> Result<Response, AppError> {
    let field = R::FIELDS
        .iter()
        .find(|f| f.name == query.field && f.kind == form::FieldKind::Markdown)
        .ok_or(AppError::NotFound)?;
    let scope = stored_scope::<R>(&state.pool, id).await?;
    let mut tx = write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        &form.csrf_token,
        R::need(Permission::Modify, scope),
    )
    .await?;
    let text = R::text(&mut tx, id, field.name)
        .await?
        .ok_or(AppError::NotFound)?;
    match markdown::toggle_task(&text, form.line, &form.version) {
        Ok((new_text, checked)) => {
            R::set_text(&mut tx, id, field.name, &new_text).await?;
            tx.commit().await?;
            let url = format!("{}/{id}/tick?field={}", R::PATH, field.name);
            let version = markdown::version_of_line(&new_text, form.line);
            Ok(Html(markdown::checkbox(
                Some(Ticks {
                    url: &url,
                    csrf_token: &form.csrf_token,
                }),
                form.line,
                &version,
                checked,
            ))
            .into_response())
        }
        Err(TickError::Changed | TickError::NotATask) => Ok((
            axum::http::StatusCode::CONFLICT,
            "Someone changed this text since you opened the page. Reload to see it.",
        )
            .into_response()),
    }
}

/// Draws posted Markdown through the shared helper, for the Preview button on every form.
/// The button names the field to preview (`preview_field`).
async fn preview(
    _signed_in: SignedIn,
    session: Session,
    Form(raw): Form<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let token = raw
        .get("csrf_token")
        .map(String::as_str)
        .unwrap_or_default();
    csrf::verify(&session, token).await?;
    let text = raw
        .get("preview_field")
        .and_then(|field| raw.get(field))
        .or_else(|| raw.get("text"))
        .map(String::as_str)
        .unwrap_or_default();
    let rendered = markdown::markdown(text, None);
    render(PreviewPage {
        html: rendered.html,
        has_diagram: rendered.has_diagram,
        csrf_token: token.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_way_back_is_only_ever_a_page_of_ours() {
        for to in [
            "//evil.example",
            "https://evil.example",
            "/a?b=c",
            "/a b",
            "talent",
            "",
        ] {
            assert_eq!(Back::new(to, "talent_id", ""), None, "{to}");
        }
        assert_eq!(Back::new("/talent-bookings/new", "talent id", ""), None);
        assert!(Back::new("/appointments/0b5c-9e", "location_id", "").is_some());
    }

    #[test]
    fn the_way_back_keeps_the_form_and_picks_the_new_row() {
        let back = Back::new(
            "/talent-bookings/new",
            "talent_id",
            "appointment_id=a1&part=Host+%26+guest&talent_id=&notice=x&returned=1",
        )
        .unwrap();
        let id = Uuid::nil();
        assert_eq!(
            back.url(Some(id)),
            format!(
                "/talent-bookings/new?appointment_id=a1&part=Host+%26+guest&returned=1\
                 &talent_id={id}&notice=picked"
            )
        );
        assert_eq!(
            back.url(None),
            "/talent-bookings/new?appointment_id=a1&part=Host+%26+guest&returned=1"
        );
    }
}
