//! Groups: who is in them, when, and which roles they hold.

use std::collections::HashMap;

use askama::Template;
use axum::{
    extract::{Path, State},
    response::Response,
    routing::post,
    Form, Router,
};
use serde::Deserialize;
use sqlx::PgConnection;
use tower_sessions::Session;
use uuid::Uuid;

use super::{choice, INPUT_TIME, SHOW_TIME};
use crate::{
    access::Access,
    audit::RequestMeta,
    auth::SignedIn,
    crud::{
        self,
        form::{Choice, Field, FieldKind, FormView, Input},
        list::{Column, Kind, ListDef},
        write::{self, Need},
        CsrfOnly, ListResource, PageContext, Record, Resource,
    },
    error::{render, AppError},
    tz, AppState,
};

pub struct Groups;

const PATH: &str = "/admin/groups";

static COLUMNS: [Column; 4] = [
    Column {
        key: "name",
        label: "Name",
        sql: "g.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "members_now",
        label: "Members now",
        sql: "(SELECT count(*) FROM group_members gm WHERE gm.group_id = g.pkid
                AND tstzrange(gm.starts_at, gm.ends_at, '[)') * gm.employment @> now())",
        kind: Kind::Int,
        shown: true,
    },
    Column {
        key: "roles_now",
        label: "Roles held now",
        sql: "(SELECT string_agg(r.name, ', ' ORDER BY r.name) FROM company_grants cg
                 JOIN roles r ON r.pkid = cg.role_id AND r.archived_at IS NULL
                WHERE cg.group_id = g.pkid AND tstzrange(cg.starts_at, cg.ends_at, '[)') @> now())",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "description",
        label: "Description",
        sql: "g.description",
        kind: Kind::Text,
        shown: false,
    },
];

static DEF: ListDef = ListDef {
    code: "groups",
    title: "Groups",
    from: "groups g",
    id: "g.pkid",
    live: Some("g.archived_at IS NULL"),
    columns: &COLUMNS,
    sort: &[("name", false)],
};

static FIELDS: [Field; 2] = [
    Field {
        name: "name",
        label: "Name",
        kind: FieldKind::Text(100),
        required: true,
        help: "",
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
        "groups_name_check" => "Give the group a name.",
        "groups_lower_idx" => "Another group already has that name.",
        "group_members_no_overlap" => "That person is already in this group for some of that time.",
        "group_members_inside_employment" => "That's outside the person's time with the company.",
        "group_members_dates_ok" => "The end must be after the start.",
        _ => return None,
    })
}

impl ListResource for Groups {
    const PATH: &'static str = PATH;
    const DEF: &'static ListDef = &DEF;

    fn can_view(access: &Access) -> bool {
        access.is_admin()
    }

    fn can_insert(access: &Access) -> bool {
        access.is_admin()
    }
}

impl Resource for Groups {
    const NOUN: &'static str = "group";
    const FIELDS: &'static [Field] = &FIELDS;

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            "SELECT name, description FROM groups WHERE pkid = $1 AND archived_at IS NULL",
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
            "INSERT INTO groups (name, description) VALUES ($1, $2) RETURNING pkid",
            input.text("name"),
            input.text("description"),
        )
        .fetch_one(conn)
        .await
    }

    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE groups SET name = $2, description = $3 WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.text("name"),
            input.text("description"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    /// An archived group gives nothing: effective_access skips it.
    async fn archive(conn: &mut PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
        let done = sqlx::query!(
            "UPDATE groups SET archived_at = now() WHERE pkid = $1 AND archived_at IS NULL",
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
            "SELECT description FROM groups WHERE pkid = $1 AND archived_at IS NULL FOR UPDATE",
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
                "UPDATE groups SET description = $2 WHERE pkid = $1",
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
        let members = sqlx::query_as!(
            MemberRow,
            r#"SELECT gm.pkid, u.pkid AS user_id, u.display_name, u.login_name,
                      to_char(gm.starts_at AT TIME ZONE $2, $3) AS "starts!",
                      coalesce(to_char(gm.ends_at AT TIME ZONE $2, $3), '') AS "ends!",
                      tstzrange(gm.starts_at, gm.ends_at, '[)') * gm.employment @> now()
                          AS "current!",
                      gm.starts_at < now() AND (gm.ends_at IS NULL OR gm.ends_at > now())
                          AS "can_end!"
                 FROM group_members gm JOIN users u ON u.pkid = gm.user_id
                WHERE gm.group_id = $1
                ORDER BY (gm.ends_at IS NULL OR gm.ends_at > now()) DESC, u.display_name,
                         gm.starts_at DESC"#,
            ctx.id,
            zone,
            SHOW_TIME
        )
        .fetch_all(&mut *conn)
        .await?;
        let grants = sqlx::query_as!(
            GrantRow,
            r#"SELECT cg.pkid, r.name AS role,
                      to_char(cg.starts_at AT TIME ZONE $2, $3) AS "starts!",
                      coalesce(to_char(cg.ends_at AT TIME ZONE $2, $3), '') AS "ends!",
                      tstzrange(cg.starts_at, cg.ends_at, '[)') @> now() AS "current!"
                 FROM company_grants cg JOIN roles r ON r.pkid = cg.role_id
                WHERE cg.group_id = $1 AND r.archived_at IS NULL
                ORDER BY cg.starts_at DESC"#,
            ctx.id,
            zone,
            SHOW_TIME
        )
        .fetch_all(&mut *conn)
        .await?;
        // People who are with the company now or will be: the only ones who can join.
        let people = sqlx::query!(
            "SELECT pkid, display_name, login_name FROM users
              WHERE ended_at IS NULL OR ended_at > now()
              ORDER BY display_name, login_name"
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|p| choice(p.pkid, format!("{} ({})", p.display_name, p.login_name)))
        .collect();
        let now = sqlx::query_scalar!(
            r#"SELECT to_char(now() AT TIME ZONE $1, $2) AS "now!""#,
            zone,
            INPUT_TIME
        )
        .fetch_one(&mut *conn)
        .await?;
        drop(conn);
        render(GroupPage {
            title: ctx.record.title,
            path: PATH,
            id: ctx.id,
            has_diagram: ctx.form.has_diagram(),
            form: ctx.form,
            notice: ctx.notice,
            csrf_token: ctx.csrf_token.to_string(),
            members,
            grants,
            people,
            now,
        })
    }
}

struct MemberRow {
    pkid: Uuid,
    user_id: Uuid,
    display_name: String,
    login_name: String,
    starts: String,
    ends: String,
    current: bool,
    can_end: bool,
}

struct GrantRow {
    pkid: Uuid,
    role: String,
    starts: String,
    ends: String,
    current: bool,
}

#[derive(Template)]
#[template(path = "admin/group.html")]
struct GroupPage {
    title: String,
    path: &'static str,
    id: Uuid,
    has_diagram: bool,
    form: FormView,
    notice: Option<&'static str>,
    csrf_token: String,
    members: Vec<MemberRow>,
    grants: Vec<GrantRow>,
    people: Vec<Choice>,
    now: String,
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(&format!("{PATH}/{{id}}/members"), post(add_member))
        .route(
            &format!("{PATH}/{{id}}/members/{{member_id}}/end"),
            post(end_member),
        )
}

#[derive(Debug, Deserialize)]
struct MemberForm {
    csrf_token: String,
    user_id: String,
    starts_at: String,
    #[serde(default)]
    ends_at: String,
}

/// Adds a person to the group from a start to an optional end. The row carries a copy of
/// their employment, so the database keeps it inside their time with the company.
async fn add_member(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    Form(form): Form<MemberForm>,
) -> Result<Response, AppError> {
    let mut tx = write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        &form.csrf_token,
        Need::Admin,
    )
    .await?;
    let again = |message: &str| {
        crud::record_page::<Groups>(
            &state.pool,
            &signed_in,
            &form.csrf_token,
            id,
            None,
            Some(message.to_string()),
        )
    };
    let Ok(user_id) = Uuid::parse_str(form.user_id.trim()) else {
        return again("Pick a person.").await;
    };
    let Some(starts) = tz::parse_local(&form.starts_at) else {
        return again("Give the membership a start date and time.").await;
    };
    let ends = match form.ends_at.trim() {
        "" => None,
        typed => match tz::parse_local(typed) {
            Some(t) => Some(t),
            None => return again("The end isn't a date and time.").await,
        },
    };
    let locals: Vec<_> = std::iter::once(starts).chain(ends).collect();
    let utc = tz::to_utc(&mut tx, &signed_in.user.time_zone, &locals).await?;
    let result = async {
        let added = sqlx::query!(
            "INSERT INTO group_members (group_id, user_id, starts_at, ends_at, employment)
             SELECT g.pkid, u.pkid, $3, $4, u.employment
               FROM groups g, users u
              WHERE g.pkid = $1 AND g.archived_at IS NULL AND u.pkid = $2",
            id,
            user_id,
            utc[0],
            utc.get(1).copied(),
        )
        .execute(&mut *tx)
        .await?;
        if added.rows_affected() == 0 {
            return Err(sqlx::Error::RowNotFound);
        }
        tx.commit().await
    }
    .await;
    if matches!(result, Err(sqlx::Error::RowNotFound)) {
        return again("Pick a person.").await;
    }
    crud::after_action::<Groups>(
        &state.pool,
        &signed_in,
        &form.csrf_token,
        id,
        result,
        explain,
    )
    .await
}

/// Ends a running membership now.
async fn end_member(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path((id, member_id)): Path<(Uuid, Uuid)>,
    Form(form): Form<CsrfOnly>,
) -> Result<Response, AppError> {
    let mut tx = write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        &form.csrf_token,
        Need::Admin,
    )
    .await?;
    let result = async {
        sqlx::query!(
            "UPDATE group_members SET ends_at = now()
              WHERE pkid = $1 AND group_id = $2 AND starts_at < now()
                AND (ends_at IS NULL OR ends_at > now())",
            member_id,
            id
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await
    }
    .await;
    crud::after_action::<Groups>(
        &state.pool,
        &signed_in,
        &form.csrf_token,
        id,
        result,
        explain,
    )
    .await
}
