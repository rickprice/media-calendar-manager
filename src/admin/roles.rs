//! Roles: which screens a role can use, and what it may do on each.

use std::collections::HashMap;

use askama::Template;
use axum::{
    extract::{Path, State},
    response::Response,
    routing::post,
    Form, Router,
};
use sqlx::PgConnection;
use tower_sessions::Session;
use uuid::Uuid;

use super::SHOW_TIME;
use crate::{
    access::Access,
    audit::RequestMeta,
    auth::SignedIn,
    crud::{
        self,
        form::{Field, FieldKind, FormView, Input},
        list::{Column, Kind, ListDef},
        write::{self, Need},
        ListResource, PageContext, Record, Resource,
    },
    error::{render, AppError},
    AppState,
};

pub struct Roles;

const PATH: &str = "/admin/roles";

static COLUMNS: [Column; 4] = [
    Column {
        key: "name",
        label: "Name",
        sql: "r.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "screens",
        label: "Screens",
        sql: "(SELECT string_agg(s.label, ', ' ORDER BY s.sort_order) FROM role_permissions rp
                 JOIN screens s ON s.pkid = rp.screen_id
                WHERE rp.role_id = r.pkid AND rp.archived_at IS NULL)",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "groups_now",
        label: "Held by groups now",
        sql: "(SELECT count(*) FROM company_grants cg
                 JOIN groups g ON g.pkid = cg.group_id AND g.archived_at IS NULL
                WHERE cg.role_id = r.pkid AND tstzrange(cg.starts_at, cg.ends_at, '[)') @> now())",
        kind: Kind::Int,
        shown: true,
    },
    Column {
        key: "description",
        label: "Description",
        sql: "r.description",
        kind: Kind::Text,
        shown: false,
    },
];

static DEF: ListDef = ListDef {
    code: "roles",
    title: "Roles",
    from: "roles r",
    id: "r.pkid",
    live: Some("r.archived_at IS NULL"),
    columns: &COLUMNS,
    sort: &[("name", false)],
};

static FIELDS: [Field; 2] = [
    Field {
        name: "name",
        label: "Name",
        kind: FieldKind::Text(100),
        required: true,
        help: "Such as Editor or Gear manager.",
    },
    Field {
        name: "description",
        label: "Description",
        kind: FieldKind::Markdown,
        required: false,
        help: "Markdown: checklists (- [ ] item), tables, ```mermaid diagrams and ```svg drawings.",
    },
];

fn explain(constraint: &str) -> Option<&'static str> {
    Some(match constraint {
        "roles_name_check" => "Give the role a name.",
        "roles_lower_idx" => "Another role already has that name.",
        _ => return None,
    })
}

impl ListResource for Roles {
    const PATH: &'static str = PATH;
    const DEF: &'static ListDef = &DEF;

    fn can_view(access: &Access) -> bool {
        access.is_admin()
    }

    fn can_insert(access: &Access) -> bool {
        access.is_admin()
    }
}

impl Resource for Roles {
    const NOUN: &'static str = "role";
    const FIELDS: &'static [Field] = &FIELDS;

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            "SELECT name, description FROM roles WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.name.clone(),
            values: HashMap::from([
                ("name".into(), r.name),
                ("description".into(), r.description),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar!(
            "INSERT INTO roles (name, description) VALUES ($1, $2) RETURNING pkid",
            input.text("name"),
            input.text("description"),
        )
        .fetch_one(conn)
        .await
    }

    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE roles SET name = $2, description = $3 WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.text("name"),
            input.text("description"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    /// An archived role gives nothing: effective_access skips it.
    async fn archive(conn: &mut PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
        let done = sqlx::query!(
            "UPDATE roles SET archived_at = now() WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .execute(conn)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    fn explain(constraint: &str) -> Option<&'static str> {
        explain(constraint)
    }

    async fn text(
        conn: &mut PgConnection,
        id: Uuid,
        field: &str,
    ) -> Result<Option<String>, sqlx::Error> {
        if field != "description" {
            return Ok(None);
        }
        sqlx::query_scalar!(
            "SELECT description FROM roles WHERE pkid = $1 AND archived_at IS NULL FOR UPDATE",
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
        if field == "description" {
            sqlx::query!(
                "UPDATE roles SET description = $2 WHERE pkid = $1",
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
        let screens = sqlx::query_as!(
            ScreenRow,
            r#"SELECT s.code, s.label, s.is_company_wide,
                      rp.pkid IS NOT NULL AS "can_view!",
                      coalesce(rp.can_insert, false) AS "can_insert!",
                      coalesce(rp.can_modify, false) AS "can_modify!",
                      coalesce(rp.can_delete, false) AS "can_delete!"
                 FROM screens s
                 LEFT JOIN role_permissions rp
                        ON rp.screen_id = s.pkid AND rp.role_id = $1 AND rp.archived_at IS NULL
                WHERE s.is_active
                ORDER BY s.sort_order"#,
            ctx.id
        )
        .fetch_all(&mut *conn)
        .await?;
        let grants = sqlx::query_as!(
            GrantRow,
            r#"SELECT cg.pkid, g.name AS group_name,
                      to_char(cg.starts_at AT TIME ZONE $2, $3) AS "starts!",
                      coalesce(to_char(cg.ends_at AT TIME ZONE $2, $3), '') AS "ends!",
                      tstzrange(cg.starts_at, cg.ends_at, '[)') @> now() AS "current!"
                 FROM company_grants cg JOIN groups g ON g.pkid = cg.group_id
                WHERE cg.role_id = $1 AND g.archived_at IS NULL
                ORDER BY cg.starts_at DESC"#,
            ctx.id,
            zone,
            SHOW_TIME
        )
        .fetch_all(&mut *conn)
        .await?;
        drop(conn);
        render(RolePage {
            title: ctx.record.title,
            path: PATH,
            id: ctx.id,
            has_diagram: ctx.form.has_diagram(),
            form: ctx.form,
            notice: ctx.notice,
            csrf_token: ctx.csrf_token.to_string(),
            screens,
            grants,
        })
    }
}

struct ScreenRow {
    code: String,
    label: String,
    is_company_wide: bool,
    can_view: bool,
    can_insert: bool,
    can_modify: bool,
    can_delete: bool,
}

struct GrantRow {
    pkid: Uuid,
    group_name: String,
    starts: String,
    ends: String,
    current: bool,
}

#[derive(Template)]
#[template(path = "admin/role.html")]
struct RolePage {
    title: String,
    path: &'static str,
    id: Uuid,
    has_diagram: bool,
    form: FormView,
    notice: Option<&'static str>,
    csrf_token: String,
    screens: Vec<ScreenRow>,
    grants: Vec<GrantRow>,
}

pub fn routes() -> Router<AppState> {
    Router::new().route(
        &format!("{PATH}/{{id}}/permissions"),
        post(save_permissions),
    )
}

/// What the matrix asks for one screen. Any of insert, modify or delete implies view, since
/// having the row is the view permission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Wanted {
    pub view: bool,
    pub insert: bool,
    pub modify: bool,
    pub delete: bool,
}

impl Wanted {
    pub fn from_form(form: &HashMap<String, String>, code: &str) -> Self {
        let on = |what: &str| form.contains_key(&format!("{what}_{code}"));
        let (insert, modify, delete) = (on("insert"), on("modify"), on("delete"));
        Wanted {
            view: on("view") || insert || modify || delete,
            insert,
            modify,
            delete,
        }
    }
}

/// Saves the permission matrix: adds rows for newly ticked screens, changes flags that differ,
/// and archives the rows of screens no longer ticked.
async fn save_permissions(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    Form(form): Form<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let token = form.get("csrf_token").cloned().unwrap_or_default();
    let mut tx = write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        &token,
        Need::Admin,
    )
    .await?;
    let result = async {
        let live = sqlx::query_scalar!(
            "SELECT pkid FROM roles WHERE pkid = $1 AND archived_at IS NULL FOR UPDATE",
            id
        )
        .fetch_optional(&mut *tx)
        .await?;
        if live.is_none() {
            return Err(sqlx::Error::RowNotFound);
        }
        // Two plain queries, not a LEFT JOIN: sqlx infers a join's nullability from the plan,
        // which changes with the data, so the offline query data would drift.
        let screens = sqlx::query!("SELECT pkid, code FROM screens WHERE is_active")
            .fetch_all(&mut *tx)
            .await?;
        let rows: HashMap<Uuid, Uuid> = sqlx::query!(
            "SELECT screen_id, pkid FROM role_permissions WHERE role_id = $1 AND archived_at IS NULL",
            id
        )
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .map(|r| (r.screen_id, r.pkid))
        .collect();
        for screen in screens {
            let want = Wanted::from_form(&form, &screen.code);
            let row_id = rows.get(&screen.pkid).copied();
            match (row_id, want.view) {
                (None, true) => {
                    sqlx::query!(
                        "INSERT INTO role_permissions
                             (role_id, screen_id, can_insert, can_modify, can_delete)
                         VALUES ($1, $2, $3, $4, $5)",
                        id,
                        screen.pkid,
                        want.insert,
                        want.modify,
                        want.delete,
                    )
                    .execute(&mut *tx)
                    .await?;
                }
                (Some(row), false) => {
                    sqlx::query!(
                        "UPDATE role_permissions SET archived_at = now() WHERE pkid = $1",
                        row
                    )
                    .execute(&mut *tx)
                    .await?;
                }
                (Some(row), true) => {
                    // The audit trigger writes nothing when no flag changed.
                    sqlx::query!(
                        "UPDATE role_permissions
                            SET can_insert = $2, can_modify = $3, can_delete = $4
                          WHERE pkid = $1",
                        row,
                        want.insert,
                        want.modify,
                        want.delete,
                    )
                    .execute(&mut *tx)
                    .await?;
                }
                (None, false) => {}
            }
        }
        tx.commit().await
    }
    .await;
    if matches!(result, Err(sqlx::Error::RowNotFound)) {
        return Err(AppError::NotFound);
    }
    crud::after_action::<Roles>(&state.pool, &signed_in, &token, id, result, explain).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_action_implies_view() {
        let form = HashMap::from([("modify_videos".to_string(), "on".to_string())]);
        assert_eq!(
            Wanted::from_form(&form, "videos"),
            Wanted {
                view: true,
                modify: true,
                ..Wanted::default()
            }
        );
        assert_eq!(Wanted::from_form(&form, "assets"), Wanted::default());
    }
}
