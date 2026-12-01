//! Lists: fixed columns, arranged by the viewer.
//!
//! Each list describes its columns once, with each column's own fixed SQL and type. A viewer
//! can hide and reorder them, sort by up to five and filter, but never add one: every key that
//! arrives (from the URL or a saved view) is looked up in the list's columns and skipped if it
//! isn't there. The query is built with `sqlx::QueryBuilder` from those fixed expressions only,
//! with every filter value parsed for its column's type and bound as a parameter.

use chrono::{DateTime, NaiveDate, NaiveDateTime, SecondsFormat, Utc};
use sqlx::{postgres::PgRow, PgConnection, Postgres, QueryBuilder, Row as _};

use super::grid::Layout;

/// The most columns, sorts and filters a list state may hold.
pub const MAX_COLUMNS: usize = 60;
pub const MAX_SORTS: usize = 5;
pub const MAX_FILTERS: usize = 50;
pub const MAX_IN_VALUES: usize = 100;
/// The longest a 'within the last / next' filter may reach, in days.
pub const MAX_DAYS: i32 = 36_500;

/// A column's type, which decides how its SQL is cast, shown and filtered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Text,
    Int,
    Bool,
    Time,
}

/// One column a list can show. `sql` is fixed in code and never comes from a request.
#[derive(Debug, PartialEq, Eq)]
pub struct Column {
    pub key: &'static str,
    pub label: &'static str,
    pub sql: &'static str,
    pub kind: Kind,
    /// Shown in the list's built-in view.
    pub shown: bool,
}

impl Column {
    /// The column's SQL, cast to its kind, so reading and comparing always see one type.
    fn expr(&self) -> String {
        let cast = match self.kind {
            Kind::Text => "text",
            Kind::Int => "bigint",
            Kind::Bool => "boolean",
            Kind::Time => "timestamptz",
        };
        format!("({})::{cast}", self.sql)
    }
}

/// A list: its code (a row of `lists`), where its rows come from, and its columns.
#[derive(Debug)]
pub struct ListDef {
    pub code: &'static str,
    pub title: &'static str,
    /// The FROM clause, joins included.
    pub from: &'static str,
    /// The row's id, shown in links.
    pub id: &'static str,
    /// The condition for rows normal pages show, such as `g.archived_at IS NULL`.
    pub live: Option<&'static str>,
    pub columns: &'static [Column],
    /// The built-in sort: (key, descending).
    pub sort: &'static [(&'static str, bool)],
}

impl ListDef {
    pub fn column(&self, key: &str) -> Option<&'static Column> {
        self.columns.iter().find(|c| c.key == key)
    }

    /// The columns, sort and (no) filters the list opens with when no view says otherwise.
    pub fn built_in(&'static self) -> ListState {
        ListState {
            columns: self.columns.iter().filter(|c| c.shown).collect(),
            sorts: self
                .sort
                .iter()
                .filter_map(|(key, desc)| self.column(key).map(|c| (c, *desc)))
                .collect(),
            filters: Vec::new(),
            layout: Layout::List,
            date: None,
        }
    }

    /// The time column `key` names, if the list has one by that key.
    pub fn time_column(&self, key: &str) -> Option<&'static Column>
    where
        Self: 'static,
    {
        self.column(key).filter(|c| c.kind == Kind::Time)
    }
}

/// A filter operator. The codes match `list_view_filters.op`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Contains,
    StartsWith,
    In,
    Between,
    WithinLast,
    WithinNext,
    IsEmpty,
    NotEmpty,
}

impl Op {
    pub const ALL: [Op; 14] = [
        Op::Eq,
        Op::Ne,
        Op::Lt,
        Op::Le,
        Op::Gt,
        Op::Ge,
        Op::Contains,
        Op::StartsWith,
        Op::In,
        Op::Between,
        Op::WithinLast,
        Op::WithinNext,
        Op::IsEmpty,
        Op::NotEmpty,
    ];

    pub fn code(self) -> &'static str {
        match self {
            Op::Eq => "eq",
            Op::Ne => "ne",
            Op::Lt => "lt",
            Op::Le => "le",
            Op::Gt => "gt",
            Op::Ge => "ge",
            Op::Contains => "contains",
            Op::StartsWith => "starts_with",
            Op::In => "in",
            Op::Between => "between",
            Op::WithinLast => "within_last",
            Op::WithinNext => "within_next",
            Op::IsEmpty => "is_empty",
            Op::NotEmpty => "not_empty",
        }
    }

    pub fn parse(code: &str) -> Option<Op> {
        Op::ALL.into_iter().find(|op| op.code() == code)
    }

    /// The operator in words, for a column of `kind`.
    pub fn label(self, kind: Kind) -> &'static str {
        match (self, kind) {
            (Op::Eq, _) => "is",
            (Op::Ne, _) => "is not",
            (Op::Lt, Kind::Time) => "before",
            (Op::Le, Kind::Time) => "on or before",
            (Op::Gt, Kind::Time) => "after",
            (Op::Ge, Kind::Time) => "on or after",
            (Op::Lt, _) => "less than",
            (Op::Le, _) => "at most",
            (Op::Gt, _) => "more than",
            (Op::Ge, _) => "at least",
            (Op::Contains, _) => "contains",
            (Op::StartsWith, _) => "starts with",
            (Op::In, _) => "is one of",
            (Op::Between, _) => "is between",
            (Op::WithinLast, _) => "within the last (days)",
            (Op::WithinNext, _) => "within the next (days)",
            (Op::IsEmpty, _) => "is empty",
            (Op::NotEmpty, _) => "is not empty",
        }
    }

    /// Whether the operator makes sense on a column of `kind`.
    pub fn fits(self, kind: Kind) -> bool {
        match kind {
            Kind::Text => matches!(
                self,
                Op::Eq
                    | Op::Ne
                    | Op::Contains
                    | Op::StartsWith
                    | Op::In
                    | Op::IsEmpty
                    | Op::NotEmpty
            ),
            Kind::Int => !matches!(
                self,
                Op::Contains | Op::StartsWith | Op::WithinLast | Op::WithinNext
            ),
            Kind::Bool => matches!(self, Op::Eq | Op::IsEmpty | Op::NotEmpty),
            Kind::Time => matches!(
                self,
                Op::Lt
                    | Op::Le
                    | Op::Gt
                    | Op::Ge
                    | Op::Between
                    | Op::WithinLast
                    | Op::WithinNext
                    | Op::IsEmpty
                    | Op::NotEmpty
            ),
        }
    }

    fn arity_ok(self, n: usize) -> bool {
        match self {
            Op::IsEmpty | Op::NotEmpty => n == 0,
            Op::Between => n == 2,
            Op::In => (1..=MAX_IN_VALUES).contains(&n),
            _ => n == 1,
        }
    }
}

/// A filter value, parsed for its column's type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Text(String),
    Int(i64),
    Bool(bool),
    Time(DateTime<Utc>),
    Days(i32),
}

impl Value {
    /// The value as kept in URLs and in `list_view_filters.vals`. Times are UTC, RFC 3339.
    pub fn to_param(&self) -> String {
        match self {
            Value::Text(s) => s.clone(),
            Value::Int(n) => n.to_string(),
            Value::Bool(b) => b.to_string(),
            Value::Time(t) => t.to_rfc3339_opts(SecondsFormat::Secs, true),
            Value::Days(n) => n.to_string(),
        }
    }
}

/// One filter: a column, an operator that fits it, and values parsed for its type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filter {
    pub column: &'static Column,
    pub op: Op,
    pub vals: Vec<Value>,
}

impl Filter {
    /// Checks a filter as it arrives (URL or saved view). Times must already be UTC.
    pub fn parse(column: &'static Column, op: Op, raw: &[String]) -> Option<Filter> {
        if !op.fits(column.kind) || !op.arity_ok(raw.len()) {
            return None;
        }
        let vals = raw
            .iter()
            .map(|r| parse_value(column.kind, op, r))
            .collect::<Option<Vec<_>>>()?;
        Some(Filter { column, op, vals })
    }

    /// The key and operator as one URL value: `login_name.contains`.
    pub fn head(&self) -> String {
        format!("{}.{}", self.column.key, self.op.code())
    }

    pub fn params(&self) -> Vec<String> {
        self.vals.iter().map(Value::to_param).collect()
    }
}

fn parse_value(kind: Kind, op: Op, raw: &str) -> Option<Value> {
    if matches!(op, Op::WithinLast | Op::WithinNext) {
        return raw
            .trim()
            .parse::<i32>()
            .ok()
            .filter(|n| (1..=MAX_DAYS).contains(n))
            .map(Value::Days);
    }
    match kind {
        Kind::Text => (raw.chars().count() <= 500).then(|| Value::Text(raw.to_string())),
        Kind::Int => raw.trim().parse().ok().map(Value::Int),
        Kind::Bool => match raw.trim() {
            "true" => Some(Value::Bool(true)),
            "false" => Some(Value::Bool(false)),
            _ => None,
        },
        Kind::Time => DateTime::parse_from_rfc3339(raw.trim())
            .ok()
            .map(|t| Value::Time(t.with_timezone(&Utc))),
    }
}

/// Which columns show, in what order, sorted and filtered how.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListState {
    pub columns: Vec<&'static Column>,
    /// (column, descending)
    pub sorts: Vec<(&'static Column, bool)>,
    pub filters: Vec<Filter>,
    /// A list, or a week or month grid.
    pub layout: Layout,
    /// The time column that places rows on a grid: always Some on a grid, None on a list.
    pub date: Option<&'static Column>,
}

impl ListState {
    /// Shows the state as `layout`, placed by the time column `date` names, or else the first
    /// time column it is sorted by, else the list's first. A list with no time column stays a
    /// list.
    pub fn with_layout(
        mut self,
        def: &'static ListDef,
        layout: Layout,
        date: Option<&str>,
    ) -> Self {
        let column = date.and_then(|k| def.time_column(k)).or_else(|| {
            self.sorts
                .iter()
                .map(|(c, _)| *c)
                .find(|c| c.kind == Kind::Time)
                .or_else(|| def.columns.iter().find(|c| c.kind == Kind::Time))
        });
        match (layout, column) {
            (Layout::Week | Layout::Month, Some(column)) => {
                self.layout = layout;
                self.date = Some(column);
            }
            _ => {
                self.layout = Layout::List;
                self.date = None;
            }
        }
        self
    }

    /// The time column a grid would place rows by, whatever the layout now.
    pub fn date_or_default(&self, def: &'static ListDef) -> Option<&'static Column> {
        self.date
            .or_else(|| self.clone().with_layout(def, Layout::Month, None).date)
    }

    /// Reads a state from URL pairs, in order: `c=key` per shown column, `s=key` or `s=-key`
    /// per sort, and `f=key.op` per filter followed by its `v=value`s, then `layout` and
    /// `date` for a grid. None when the pairs name no column the list has, so the caller falls
    /// back to a saved or built-in view.
    pub fn from_pairs(def: &'static ListDef, pairs: &[(String, String)]) -> Option<ListState> {
        let mut state = ListState {
            columns: Vec::new(),
            sorts: Vec::new(),
            filters: Vec::new(),
            layout: Layout::List,
            date: None,
        };
        let mut layout = Layout::List;
        let mut date: Option<&str> = None;
        // Filters arrive as a head followed by values; collect, then check each.
        let mut raw_filters: Vec<(String, Vec<String>)> = Vec::new();
        for (key, value) in pairs {
            match key.as_str() {
                "c" => {
                    if let Some(col) = def.column(value) {
                        if !state.columns.iter().any(|c| c.key == col.key)
                            && state.columns.len() < MAX_COLUMNS
                        {
                            state.columns.push(col);
                        }
                    }
                }
                "s" => {
                    let (desc, k) = match value.strip_prefix('-') {
                        Some(k) => (true, k),
                        None => (false, value.as_str()),
                    };
                    if let Some(col) = def.column(k) {
                        if !state.sorts.iter().any(|(c, _)| c.key == col.key)
                            && state.sorts.len() < MAX_SORTS
                        {
                            state.sorts.push((col, desc));
                        }
                    }
                }
                "layout" => layout = Layout::parse(value).unwrap_or(Layout::List),
                "date" => date = Some(value.as_str()),
                "f" => raw_filters.push((value.clone(), Vec::new())),
                "v" => {
                    if let Some((_, vals)) = raw_filters.last_mut() {
                        vals.push(value.clone());
                    }
                }
                _ => {}
            }
        }
        if state.columns.is_empty() {
            return None;
        }
        state.filters = raw_filters
            .iter()
            .filter_map(|(head, vals)| parse_head(def, head, vals))
            .take(MAX_FILTERS)
            .collect();
        Some(state.with_layout(def, layout, date))
    }

    /// Builds a state from a saved view's stored keys, skipping any the code no longer has.
    /// A view whose columns have all gone opens with the built-in columns.
    pub fn from_saved(
        def: &'static ListDef,
        columns: &[String],
        sort_keys: &[String],
        sort_desc: &[bool],
        filters: &[(String, String, Vec<String>)],
        layout: &str,
        date: Option<&str>,
    ) -> ListState {
        let mut pairs: Vec<(String, String)> = Vec::new();
        for c in columns {
            pairs.push(("c".into(), c.clone()));
        }
        for (k, desc) in sort_keys.iter().zip(sort_desc) {
            pairs.push(("s".into(), if *desc { format!("-{k}") } else { k.clone() }));
        }
        for (key, op, vals) in filters {
            pairs.push(("f".into(), format!("{key}.{op}")));
            for v in vals {
                pairs.push(("v".into(), v.clone()));
            }
        }
        pairs.push(("layout".into(), layout.to_string()));
        if let Some(date) = date {
            pairs.push(("date".into(), date.to_string()));
        }
        if let Some(state) = ListState::from_pairs(def, &pairs) {
            return state;
        }
        // Every column the view named has gone: show the built-in ones, but keep its sort and
        // filters.
        let mut with_built_in: Vec<(String, String)> = def
            .built_in()
            .columns
            .iter()
            .map(|c| ("c".to_string(), c.key.to_string()))
            .collect();
        with_built_in.extend(pairs.into_iter().filter(|(k, _)| k != "c"));
        ListState::from_pairs(def, &with_built_in).unwrap_or_else(|| def.built_in())
    }

    /// Applies `layout` and `date` from URL pairs, when they name a layout, over this state.
    pub fn layout_from_pairs(self, def: &'static ListDef, pairs: &[(String, String)]) -> Self {
        let find = |key: &str| {
            pairs
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.as_str())
        };
        match find("layout").and_then(Layout::parse) {
            Some(layout) => self.with_layout(def, layout, find("date")),
            None => self,
        }
    }

    /// The state as URL pairs, the inverse of [`ListState::from_pairs`].
    pub fn to_pairs(&self) -> Vec<(&'static str, String)> {
        let mut pairs: Vec<(&'static str, String)> = Vec::new();
        for c in &self.columns {
            pairs.push(("c", c.key.to_string()));
        }
        for (c, desc) in &self.sorts {
            pairs.push((
                "s",
                if *desc {
                    format!("-{}", c.key)
                } else {
                    c.key.to_string()
                },
            ));
        }
        for f in &self.filters {
            pairs.push(("f", f.head()));
            for v in f.params() {
                pairs.push(("v", v));
            }
        }
        if let Some(date) = self.date {
            pairs.push(("layout", self.layout.code().to_string()));
            pairs.push(("date", date.key.to_string()));
        }
        pairs
    }

    /// The state as a URL query string (no leading `?`).
    pub fn to_query(&self) -> String {
        let mut out = form_urlencoded::Serializer::new(String::new());
        for (k, v) in self.to_pairs() {
            out.append_pair(k, &v);
        }
        out.finish()
    }
}

/// Reads `key.op` and its values into a filter, or None if anything doesn't fit.
pub fn parse_head(def: &'static ListDef, head: &str, vals: &[String]) -> Option<Filter> {
    let (key, op) = head.rsplit_once('.')?;
    Filter::parse(def.column(key)?, Op::parse(op)?, vals)
}

/// One cell as read from the database. Times are already in the viewer's zone.
#[derive(Debug, Clone, PartialEq)]
pub enum Cell {
    Text(Option<String>),
    Int(Option<i64>),
    Bool(Option<bool>),
    Time(Option<NaiveDateTime>),
}

impl Cell {
    /// The cell as shown on the page and in CSV.
    pub fn display(&self) -> String {
        match self {
            Cell::Text(v) => v.clone().unwrap_or_default(),
            Cell::Int(v) => v.map(|n| n.to_string()).unwrap_or_default(),
            Cell::Bool(v) => match v {
                Some(true) => "Yes".into(),
                Some(false) => "No".into(),
                None => String::new(),
            },
            Cell::Time(v) => v
                .map(|t| t.format(crate::tz::DISPLAY_FORMAT).to_string())
                .unwrap_or_default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub id: String,
    pub cells: Vec<Cell>,
}

/// Builds the list query: the list's own rows (live only), the caller's access condition,
/// then the view's filters, sort and the page. `restrict` must push `" AND ..."` or nothing.
pub fn select(
    def: &ListDef,
    state: &ListState,
    zone: &str,
    restrict: impl FnOnce(&mut QueryBuilder<Postgres>),
    limit: i64,
    offset: i64,
) -> QueryBuilder<Postgres> {
    let mut qb = QueryBuilder::new("");
    push_body(&mut qb, def, state, zone, restrict, None);
    qb.push(" ORDER BY ");
    for (col, desc) in &state.sorts {
        qb.push(format!(
            "{} {} NULLS LAST, ",
            col.expr(),
            if *desc { "DESC" } else { "ASC" }
        ));
    }
    qb.push(def.id);
    qb.push(" LIMIT ");
    qb.push_bind(limit);
    qb.push(" OFFSET ");
    qb.push_bind(offset);
    qb
}

/// Like [`select`], for a month grid: rows in time order by `state`'s first column (a time),
/// but only the first `per_day` of each day in `zone`, each with its day's total row count
/// after its cells. The database picks and counts, so a busy month sends only what its
/// cells draw.
pub fn select_by_day(
    def: &ListDef,
    state: &ListState,
    zone: &str,
    restrict: impl FnOnce(&mut QueryBuilder<Postgres>),
    per_day: i64,
    limit: i64,
) -> QueryBuilder<Postgres> {
    let mut qb = QueryBuilder::new("SELECT * FROM (");
    let date = state.columns.first().copied();
    push_body(&mut qb, def, state, zone, restrict, date);
    if let Some(date) = date {
        qb.push(format!(
            " WINDOW day AS (PARTITION BY (({} AT TIME ZONE ",
            date.expr()
        ));
        qb.push_bind(zone.to_string());
        qb.push("))::date)");
    }
    qb.push(") g WHERE day_rank <= ");
    qb.push_bind(per_day);
    // The first cell is the time in `zone`; then the id, so ties keep one order.
    qb.push(" ORDER BY 2, 1 LIMIT ");
    qb.push_bind(limit);
    qb
}

/// `SELECT id, cells FROM ... WHERE live AND access AND filters`, plus a day's total and rank
/// by `by_day` (whose window the caller names `day`).
fn push_body(
    qb: &mut QueryBuilder<Postgres>,
    def: &ListDef,
    state: &ListState,
    zone: &str,
    restrict: impl FnOnce(&mut QueryBuilder<Postgres>),
    by_day: Option<&Column>,
) {
    qb.push(format!("SELECT ({})::text AS id", def.id));
    for col in &state.columns {
        qb.push(", ");
        if col.kind == Kind::Time {
            qb.push(format!("({} AT TIME ZONE ", col.expr()));
            qb.push_bind(zone.to_string());
            qb.push(")");
        } else {
            qb.push(col.expr());
        }
    }
    if let Some(date) = by_day {
        qb.push(format!(
            ", count(*) OVER day AS day_total, \
             row_number() OVER (day ORDER BY {} NULLS LAST, {}) AS day_rank",
            date.expr(),
            def.id
        ));
    }
    qb.push(format!(" FROM {} WHERE TRUE", def.from));
    if let Some(live) = def.live {
        qb.push(format!(" AND {live}"));
    }
    // Access first: nothing a view says can widen it.
    restrict(qb);
    for filter in &state.filters {
        qb.push(" AND ");
        push_filter(qb, filter);
    }
}

/// Narrows a query to rows whose time `column` falls on the days from `start` up to (not
/// including) `end`, counted in `zone`: from midnight at the start of `start` to midnight at the
/// start of `end`, each turned into UTC with `local_to_utc`, so a day with a clock change is
/// 23 or 25 hours long. Both dates are bound.
pub fn push_local_days(
    qb: &mut QueryBuilder<Postgres>,
    column: &Column,
    zone: &str,
    start: NaiveDate,
    end: NaiveDate,
) {
    let e = column.expr();
    for (op, day) in [(">=", start), ("<", end)] {
        qb.push(format!(" AND {e} {op} local_to_utc("));
        qb.push_bind(day.and_time(chrono::NaiveTime::MIN));
        qb.push("::timestamp, ");
        qb.push_bind(zone.to_string());
        qb.push(")");
    }
}

/// Escapes `%`, `_` and `\` so a typed value matches literally in ILIKE.
fn like_literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn push_value(qb: &mut QueryBuilder<Postgres>, value: &Value) {
    match value {
        Value::Text(s) => qb.push_bind(s.clone()),
        Value::Int(n) => qb.push_bind(*n),
        Value::Bool(b) => qb.push_bind(*b),
        Value::Time(t) => qb.push_bind(*t),
        Value::Days(n) => qb.push_bind(*n),
    };
}

fn push_filter(qb: &mut QueryBuilder<Postgres>, f: &Filter) {
    let e = f.column.expr();
    let first = f.vals.first();
    let compare = |qb: &mut QueryBuilder<Postgres>, sql_op: &str| {
        qb.push(format!("{e} {sql_op} "));
        if let Some(v) = first {
            push_value(qb, v);
        }
    };
    match f.op {
        Op::Eq => compare(qb, "="),
        Op::Ne => compare(qb, "IS DISTINCT FROM"),
        Op::Lt => compare(qb, "<"),
        Op::Le => compare(qb, "<="),
        Op::Gt => compare(qb, ">"),
        Op::Ge => compare(qb, ">="),
        Op::Contains | Op::StartsWith => {
            let typed = match first {
                Some(Value::Text(s)) => like_literal(s),
                _ => String::new(),
            };
            let pattern = if f.op == Op::Contains {
                format!("%{typed}%")
            } else {
                format!("{typed}%")
            };
            qb.push(format!("{e} ILIKE "));
            qb.push_bind(pattern);
        }
        Op::In => {
            qb.push(format!("{e} = ANY("));
            if f.column.kind == Kind::Int {
                let ints: Vec<i64> = f
                    .vals
                    .iter()
                    .filter_map(|v| match v {
                        Value::Int(n) => Some(*n),
                        _ => None,
                    })
                    .collect();
                qb.push_bind(ints);
            } else {
                let texts: Vec<String> = f.vals.iter().map(Value::to_param).collect();
                qb.push_bind(texts);
            }
            qb.push(")");
        }
        Op::Between => {
            qb.push(format!("{e} BETWEEN "));
            if let [a, b] = f.vals.as_slice() {
                push_value(qb, a);
                qb.push(" AND ");
                push_value(qb, b);
            }
        }
        Op::WithinLast | Op::WithinNext => {
            let days = match first {
                Some(Value::Days(n)) => *n,
                _ => 0,
            };
            if f.op == Op::WithinLast {
                qb.push(format!("{e} BETWEEN now() - make_interval(days => "));
                qb.push_bind(days);
                qb.push(") AND now()");
            } else {
                qb.push(format!(
                    "{e} BETWEEN now() AND now() + make_interval(days => "
                ));
                qb.push_bind(days);
                qb.push(")");
            }
        }
        Op::IsEmpty | Op::NotEmpty => {
            let empty = if f.column.kind == Kind::Text {
                format!("({e} IS NULL OR {e} = '')")
            } else {
                format!("{e} IS NULL")
            };
            if f.op == Op::IsEmpty {
                qb.push(empty);
            } else {
                qb.push(format!("NOT {empty}"));
            }
        }
    }
}

fn read_row(row: &PgRow, state: &ListState) -> Result<Row, sqlx::Error> {
    let mut cells = Vec::with_capacity(state.columns.len());
    for (i, col) in state.columns.iter().enumerate() {
        let at = i + 1;
        cells.push(match col.kind {
            Kind::Text => Cell::Text(row.try_get(at)?),
            Kind::Int => Cell::Int(row.try_get(at)?),
            Kind::Bool => Cell::Bool(row.try_get(at)?),
            Kind::Time => Cell::Time(row.try_get(at)?),
        });
    }
    Ok(Row {
        id: row.try_get(0)?,
        cells,
    })
}

/// Runs a query from [`select`] and reads its rows.
pub async fn fetch(
    conn: &mut PgConnection,
    mut qb: QueryBuilder<Postgres>,
    state: &ListState,
) -> Result<Vec<Row>, sqlx::Error> {
    let rows = qb.build().fetch_all(conn).await?;
    rows.iter().map(|r| read_row(r, state)).collect()
}

/// Runs a query from [`select_by_day`]: each row with its day's total row count.
pub async fn fetch_by_day(
    conn: &mut PgConnection,
    mut qb: QueryBuilder<Postgres>,
    state: &ListState,
) -> Result<Vec<(Row, i64)>, sqlx::Error> {
    let rows = qb.build().fetch_all(conn).await?;
    rows.iter()
        .map(|r| Ok((read_row(r, state)?, r.try_get(state.columns.len() + 1)?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    static COLUMNS: [Column; 4] = [
        Column {
            key: "name",
            label: "Name",
            sql: "t.name",
            kind: Kind::Text,
            shown: true,
        },
        Column {
            key: "size",
            label: "Size",
            sql: "t.size",
            kind: Kind::Int,
            shown: true,
        },
        Column {
            key: "done",
            label: "Done",
            sql: "t.done",
            kind: Kind::Bool,
            shown: false,
        },
        Column {
            key: "at",
            label: "At",
            sql: "t.at",
            kind: Kind::Time,
            shown: true,
        },
    ];

    static DEF: ListDef = ListDef {
        code: "test",
        title: "Test",
        from: "things t",
        id: "t.pkid",
        live: Some("t.archived_at IS NULL"),
        columns: &COLUMNS,
        sort: &[("name", false)],
    };

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn keys(state: &ListState) -> Vec<&str> {
        state.columns.iter().map(|c| c.key).collect()
    }

    #[test]
    fn built_in_shows_the_shown_columns_and_sort() {
        let state = DEF.built_in();
        assert_eq!(keys(&state), ["name", "size", "at"]);
        assert_eq!(state.sorts.len(), 1);
        assert!(state.filters.is_empty());
    }

    #[test]
    fn unknown_and_repeated_keys_are_skipped() {
        let state = ListState::from_pairs(
            &DEF,
            &pairs(&[
                ("c", "size"),
                ("c", "password_hash"),
                ("c", "size"),
                ("c", "name; DROP TABLE users"),
                ("c", "done"),
                ("s", "-size"),
                ("s", "evil"),
                ("s", "size"),
            ]),
        )
        .unwrap();
        assert_eq!(keys(&state), ["size", "done"]);
        assert_eq!(state.sorts.len(), 1);
        assert!(state.sorts[0].1);
    }

    #[test]
    fn no_known_column_means_no_state() {
        assert!(ListState::from_pairs(&DEF, &pairs(&[("c", "nope")])).is_none());
        assert!(ListState::from_pairs(&DEF, &pairs(&[("s", "name")])).is_none());
    }

    #[test]
    fn at_most_five_sorts() {
        let mut p = vec![("c".to_string(), "name".to_string())];
        for k in ["name", "size", "done", "at"] {
            p.push(("s".into(), k.into()));
        }
        let state = ListState::from_pairs(&DEF, &p).unwrap();
        assert_eq!(state.sorts.len(), 4);
    }

    #[test]
    fn filters_are_checked_for_operator_and_value() {
        let state = ListState::from_pairs(
            &DEF,
            &pairs(&[
                ("c", "name"),
                ("f", "name.contains"),
                ("v", "sam"),
                ("f", "size.between"),
                ("v", "1"),
                ("v", "9"),
                ("f", "size.contains"), // doesn't fit an Int column
                ("v", "1"),
                ("f", "size.eq"), // not a number
                ("v", "1 OR 1=1"),
                ("f", "done.eq"),
                ("v", "true"),
                ("f", "at.gt"),
                ("v", "2026-11-29T05:00:00Z"),
                ("f", "at.gt"), // not UTC RFC 3339
                ("v", "yesterday"),
                ("f", "at.within_last"),
                ("v", "7"),
                ("f", "at.within_last"),
                ("v", "0"),
                ("f", "name.is_empty"),
                ("f", "name.is_empty"), // values where none fit
                ("v", "x"),
                ("f", "secret.eq"),
                ("v", "x"),
                ("f", "name.drop_table"),
                ("v", "x"),
            ]),
        )
        .unwrap();
        let heads: Vec<String> = state.filters.iter().map(Filter::head).collect();
        assert_eq!(
            heads,
            [
                "name.contains",
                "size.between",
                "done.eq",
                "at.gt",
                "at.within_last",
                "name.is_empty"
            ]
        );
    }

    #[test]
    fn state_round_trips_through_the_url() {
        let p = pairs(&[
            ("c", "at"),
            ("c", "name"),
            ("s", "-at"),
            ("s", "name"),
            ("f", "name.in"),
            ("v", "a&b"),
            ("v", "c=d"),
            ("f", "at.between"),
            ("v", "2026-01-01T00:00:00Z"),
            ("v", "2026-02-01T00:00:00Z"),
            ("layout", "month"),
            ("date", "at"),
        ]);
        let state = ListState::from_pairs(&DEF, &p).unwrap();
        let query = state.to_query();
        let back: Vec<(String, String)> = form_urlencoded::parse(query.as_bytes())
            .into_owned()
            .collect();
        assert_eq!(back, p);
        assert_eq!(ListState::from_pairs(&DEF, &back).unwrap(), state);
    }

    #[test]
    fn a_saved_view_whose_columns_went_keeps_its_sort_and_filters() {
        let state = ListState::from_saved(
            &DEF,
            &["gone".into()],
            &["size".into()],
            &[true],
            &[("name".into(), "eq".into(), vec!["x".into()])],
            "month",
            Some("gone"),
        );
        assert_eq!(keys(&state), ["name", "size", "at"]);
        assert_eq!(state.sorts[0].0.key, "size");
        assert_eq!(state.filters.len(), 1);
        // The grid stays, placed by the list's time column.
        assert_eq!(state.layout, Layout::Month);
        assert_eq!(state.date.map(|c| c.key), Some("at"));
    }

    #[test]
    fn a_grid_needs_a_time_column() {
        let p = pairs(&[("c", "name"), ("layout", "week"), ("date", "size")]);
        let state = ListState::from_pairs(&DEF, &p).unwrap();
        assert_eq!(state.layout, Layout::Week);
        assert_eq!(state.date.map(|c| c.key), Some("at"), "size is not a time");
        let p = pairs(&[("c", "name"), ("layout", "list"), ("date", "at")]);
        let state = ListState::from_pairs(&DEF, &p).unwrap();
        assert_eq!((state.layout, state.date), (Layout::List, None));
        let p = pairs(&[("c", "name"), ("layout", "year")]);
        assert_eq!(
            ListState::from_pairs(&DEF, &p).unwrap().layout,
            Layout::List
        );
    }

    #[test]
    fn select_binds_every_value_and_uses_only_fixed_sql() {
        let state = ListState::from_pairs(
            &DEF,
            &pairs(&[
                ("c", "name"),
                ("c", "at"),
                ("s", "-size"),
                ("f", "name.contains"),
                ("v", "'; DROP TABLE users; --"),
                ("f", "size.in"),
                ("v", "1"),
                ("v", "2"),
            ]),
        )
        .unwrap();
        let qb = select(
            &DEF,
            &state,
            "UTC",
            |qb| {
                qb.push(" AND t.owner = 1");
            },
            101,
            0,
        );
        let sql = qb.into_string();
        assert!(!sql.contains("DROP"));
        assert_eq!(
            sql,
            "SELECT (t.pkid)::text AS id, (t.name)::text, ((t.at)::timestamptz AT TIME ZONE $1) \
             FROM things t WHERE TRUE AND t.archived_at IS NULL AND t.owner = 1 \
             AND (t.name)::text ILIKE $2 AND (t.size)::bigint = ANY($3) \
             ORDER BY (t.size)::bigint DESC NULLS LAST, t.pkid LIMIT $4 OFFSET $5"
        );
    }

    #[test]
    fn a_day_range_binds_its_dates_and_zone() {
        let mut qb = QueryBuilder::new("SELECT 1 FROM things t WHERE TRUE");
        let day = |s| NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap();
        push_local_days(
            &mut qb,
            &COLUMNS[3],
            "America/Toronto",
            day("2026-11-01"),
            day("2026-11-08"),
        );
        assert_eq!(
            qb.into_string(),
            "SELECT 1 FROM things t WHERE TRUE \
             AND (t.at)::timestamptz >= local_to_utc($1::timestamp, $2) \
             AND (t.at)::timestamptz < local_to_utc($3::timestamp, $4)"
        );
    }

    #[test]
    fn a_month_asks_the_database_for_each_days_first_rows() {
        let state = ListState::from_pairs(&DEF, &pairs(&[("c", "at"), ("c", "name")])).unwrap();
        let sql = select_by_day(&DEF, &state, "UTC", |_| {}, 4, 1001).into_string();
        assert_eq!(
            sql,
            "SELECT * FROM (SELECT (t.pkid)::text AS id, ((t.at)::timestamptz AT TIME ZONE $1), \
             (t.name)::text, count(*) OVER day AS day_total, row_number() OVER (day ORDER BY \
             (t.at)::timestamptz NULLS LAST, t.pkid) AS day_rank FROM things t WHERE TRUE \
             AND t.archived_at IS NULL WINDOW day AS (PARTITION BY (((t.at)::timestamptz AT TIME ZONE $2))::date)) g \
             WHERE day_rank <= $3 ORDER BY 2, 1 LIMIT $4"
        );
    }

    #[test]
    fn like_values_match_literally() {
        assert_eq!(like_literal(r"50%_off\"), r"50\%\_off\\");
    }

    #[test]
    fn operators_fit_their_kinds() {
        assert!(Op::Contains.fits(Kind::Text));
        assert!(!Op::Contains.fits(Kind::Int));
        assert!(!Op::Lt.fits(Kind::Bool));
        assert!(Op::WithinNext.fits(Kind::Time));
        assert!(!Op::Eq.fits(Kind::Time));
        for op in Op::ALL {
            assert_eq!(Op::parse(op.code()), Some(op));
        }
    }

    #[test]
    fn cells_display_plainly() {
        assert_eq!(Cell::Bool(Some(true)).display(), "Yes");
        assert_eq!(Cell::Int(None).display(), "");
        let t = NaiveDateTime::parse_from_str("2026-11-29 08:05", "%Y-%m-%d %H:%M").unwrap();
        assert_eq!(Cell::Time(Some(t)).display(), "2026-11-29 08:05");
    }
}
