//! Saved list views: personal ones (an owner) and shared ones (no owner, kept by admins).
//!
//! Every function takes the viewer, and only ever reads or changes views that viewer may
//! use: their own, or the shared ones. Whether they may change a shared view (admins only) is
//! the caller's check, done before the write transaction opens.

use sqlx::PgConnection;
use uuid::Uuid;

use super::list::{ListDef, ListState};

/// A view as offered in a list's menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewSummary {
    pub pkid: Uuid,
    pub name: String,
    pub shared: bool,
    pub is_default: bool,
}

/// A view with everything needed to show the list its way.
#[derive(Debug, Clone)]
pub struct SavedView {
    pub summary: ViewSummary,
    pub state: ListState,
}

/// The views `user` can pick on list `list_code`: their own first, then the shared ones.
pub async fn menu(
    conn: &mut PgConnection,
    list_code: &str,
    user: Uuid,
) -> Result<Vec<ViewSummary>, sqlx::Error> {
    sqlx::query_as!(
        ViewSummary,
        r#"SELECT pkid, name, owner_user_id IS NULL AS "shared!", is_default
             FROM list_views
            WHERE list_code = $1 AND archived_at IS NULL
              AND (owner_user_id = $2 OR owner_user_id IS NULL)
            ORDER BY owner_user_id IS NULL, lower(name)"#,
        list_code,
        user
    )
    .fetch_all(conn)
    .await
}

/// One view by id, if `user` may use it on this list.
pub async fn load(
    conn: &mut PgConnection,
    def: &'static ListDef,
    user: Uuid,
    view_id: Uuid,
) -> Result<Option<SavedView>, sqlx::Error> {
    let row = sqlx::query!(
        r#"SELECT pkid, name, owner_user_id IS NULL AS "shared!", is_default,
                  columns, sort_keys, sort_desc, layout, date_column
             FROM list_views
            WHERE pkid = $1 AND list_code = $2 AND archived_at IS NULL
              AND (owner_user_id = $3 OR owner_user_id IS NULL)"#,
        view_id,
        def.code,
        user
    )
    .fetch_optional(&mut *conn)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let filters = sqlx::query!(
        "SELECT column_key, op, vals FROM list_view_filters
          WHERE view_id = $1 AND archived_at IS NULL
          ORDER BY position",
        row.pkid
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|f| (f.column_key, f.op, f.vals))
    .collect::<Vec<_>>();
    Ok(Some(SavedView {
        summary: ViewSummary {
            pkid: row.pkid,
            name: row.name,
            shared: row.shared,
            is_default: row.is_default,
        },
        state: ListState::from_saved(
            def,
            &row.columns,
            &row.sort_keys,
            &row.sort_desc,
            &filters,
            &row.layout,
            row.date_column.as_deref(),
        ),
    }))
}

/// The view a list opens on: the user's own default, else the shared default.
pub async fn default_view(
    conn: &mut PgConnection,
    def: &'static ListDef,
    user: Uuid,
) -> Result<Option<SavedView>, sqlx::Error> {
    let id = sqlx::query_scalar!(
        "SELECT pkid FROM list_views
          WHERE list_code = $1 AND is_default AND archived_at IS NULL
            AND (owner_user_id = $2 OR owner_user_id IS NULL)
          ORDER BY owner_user_id IS NULL
          LIMIT 1",
        def.code,
        user
    )
    .fetch_optional(&mut *conn)
    .await?;
    match id {
        Some(id) => load(conn, def, user, id).await,
        None => Ok(None),
    }
}

/// Who a view belongs to, if `user` may use it on this list: Some(true) shared, Some(false)
/// their own, None neither.
pub async fn shared(
    conn: &mut PgConnection,
    list_code: &str,
    user: Uuid,
    view_id: Uuid,
) -> Result<Option<bool>, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT owner_user_id IS NULL AS "shared!" FROM list_views
            WHERE pkid = $1 AND list_code = $2 AND archived_at IS NULL
              AND (owner_user_id = $3 OR owner_user_id IS NULL)"#,
        view_id,
        list_code,
        user
    )
    .fetch_optional(conn)
    .await
}

struct Parts {
    columns: Vec<String>,
    sort_keys: Vec<String>,
    sort_desc: Vec<bool>,
    layout: &'static str,
    date: Option<&'static str>,
}

fn parts(state: &ListState) -> Parts {
    Parts {
        columns: state.columns.iter().map(|c| c.key.to_string()).collect(),
        sort_keys: state.sorts.iter().map(|(c, _)| c.key.to_string()).collect(),
        sort_desc: state.sorts.iter().map(|(_, d)| *d).collect(),
        layout: state.layout.code(),
        date: state.date.map(|c| c.key),
    }
}

async fn write_filters(
    conn: &mut PgConnection,
    view_id: Uuid,
    state: &ListState,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE list_view_filters SET archived_at = now()
          WHERE view_id = $1 AND archived_at IS NULL",
        view_id
    )
    .execute(&mut *conn)
    .await?;
    for (position, filter) in state.filters.iter().enumerate() {
        sqlx::query!(
            "INSERT INTO list_view_filters (view_id, position, column_key, op, vals)
             VALUES ($1, $2, $3, $4, $5)",
            view_id,
            position as i32,
            filter.column.key,
            filter.op.code(),
            &filter.params(),
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// Saves `state` as a new view. `owner` None makes it shared.
pub async fn create(
    conn: &mut PgConnection,
    list_code: &str,
    owner: Option<Uuid>,
    name: &str,
    state: &ListState,
) -> Result<Uuid, sqlx::Error> {
    let p = parts(state);
    let id = sqlx::query_scalar!(
        "INSERT INTO list_views (owner_user_id, list_code, name, columns, sort_keys, sort_desc,
                                 layout, date_column)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
         RETURNING pkid",
        owner,
        list_code,
        name.trim(),
        &p.columns,
        &p.sort_keys,
        &p.sort_desc,
        p.layout,
        p.date,
    )
    .fetch_one(&mut *conn)
    .await?;
    write_filters(conn, id, state).await?;
    Ok(id)
}

/// Replaces a view's columns, sort, filters and layout with `state`.
pub async fn update(
    conn: &mut PgConnection,
    view_id: Uuid,
    state: &ListState,
) -> Result<(), sqlx::Error> {
    let p = parts(state);
    sqlx::query!(
        "UPDATE list_views SET columns = $2, sort_keys = $3, sort_desc = $4, layout = $5,
                               date_column = $6
          WHERE pkid = $1 AND archived_at IS NULL",
        view_id,
        &p.columns,
        &p.sort_keys,
        &p.sort_desc,
        p.layout,
        p.date,
    )
    .execute(&mut *conn)
    .await?;
    write_filters(conn, view_id, state).await
}

/// Makes a view the default for its owner (or, for a shared view, for everyone), or stops it
/// being one.
pub async fn set_default(
    conn: &mut PgConnection,
    view_id: Uuid,
    is_default: bool,
) -> Result<(), sqlx::Error> {
    if is_default {
        // Only one default per owner and list: clear the old one first.
        sqlx::query!(
            "UPDATE list_views o SET is_default = FALSE
               FROM list_views v
              WHERE v.pkid = $1 AND o.pkid <> v.pkid AND o.list_code = v.list_code
                AND o.owner_user_id IS NOT DISTINCT FROM v.owner_user_id
                AND o.is_default AND o.archived_at IS NULL",
            view_id
        )
        .execute(&mut *conn)
        .await?;
    }
    sqlx::query!(
        "UPDATE list_views SET is_default = $2 WHERE pkid = $1 AND archived_at IS NULL",
        view_id,
        is_default
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Archives a view; it leaves every menu, and stops being anyone's default.
pub async fn archive(conn: &mut PgConnection, view_id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE list_views SET archived_at = now(), is_default = FALSE
          WHERE pkid = $1 AND archived_at IS NULL",
        view_id
    )
    .execute(conn)
    .await?;
    Ok(())
}
