//! Users: people's periods with the company, their admin or auditor assignments, temporary
//! passwords and locks. Users are never deleted; leaving is an end date.

use std::collections::HashMap;

use askama::Template;
use axum::{
    extract::{Path, State},
    response::{IntoResponse, Redirect, Response},
    routing::post,
    Form, Router,
};
use password_auth::generate_hash;
use serde::Deserialize;
use serde_json::json;
use sqlx::PgConnection;
use tower_sessions::Session;
use uuid::Uuid;

use super::{choice, INPUT_TIME, SHOW_TIME};
use crate::{
    access::Access,
    audit::{self, Event, RequestMeta},
    auth::{normalize_login_name, SignedIn},
    crud::{
        self,
        form::{Choice, Field, FieldKind, FormView, Input},
        list::{Column, Kind, ListDef},
        write::{self, Need},
        CsrfOnly, ListResource, PageContext, Record, Resource,
    },
    error::{render, AppError},
    passkeys, password, two_factor, tz, AppState,
};

pub struct Users;

const PATH: &str = "/admin/users";

static COLUMNS: [Column; 14] = [
    Column {
        key: "display_name",
        label: "Name",
        sql: "u.display_name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "login_name",
        label: "Login name",
        sql: "u.login_name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "email",
        label: "Email",
        sql: "u.email",
        kind: Kind::Text,
        shown: false,
    },
    Column {
        key: "system_role",
        label: "Admin or auditor",
        sql: "(SELECT sr.role FROM system_roles sr WHERE sr.user_id = u.pkid
                 AND tstzrange(sr.starts_at, sr.ends_at, '[)') * sr.employment @> now())",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "groups_now",
        label: "Groups now",
        sql: "(SELECT count(*) FROM group_members gm JOIN groups g ON g.pkid = gm.group_id
                WHERE gm.user_id = u.pkid AND g.archived_at IS NULL
                  AND tstzrange(gm.starts_at, gm.ends_at, '[)') * gm.employment @> now())",
        kind: Kind::Int,
        shown: true,
    },
    Column {
        key: "current",
        label: "With us now",
        sql: "u.employment @> now()",
        kind: Kind::Bool,
        shown: true,
    },
    Column {
        key: "can_login",
        label: "Can sign in",
        sql: "u.can_login",
        kind: Kind::Bool,
        shown: false,
    },
    Column {
        key: "two_factor",
        label: "Two-factor on",
        sql: "(u.totp_confirmed_at IS NOT NULL OR EXISTS (SELECT 1 FROM passkeys p
                WHERE p.user_id = u.pkid AND p.archived_at IS NULL))",
        kind: Kind::Bool,
        shown: false,
    },
    Column {
        key: "locked",
        label: "Locked",
        sql: "u.locked_at IS NOT NULL",
        kind: Kind::Bool,
        shown: true,
    },
    Column {
        key: "time_zone",
        label: "Time zone",
        sql: "(SELECT code FROM time_zones tz WHERE tz.pkid = u.time_zone_id)",
        kind: Kind::Text,
        shown: false,
    },
    Column {
        key: "started_at",
        label: "Started",
        sql: "u.started_at",
        kind: Kind::Time,
        shown: true,
    },
    Column {
        key: "ended_at",
        label: "Ended",
        sql: "u.ended_at",
        kind: Kind::Time,
        shown: true,
    },
    Column {
        key: "last_login_at",
        label: "Last sign-in",
        sql: "u.last_login_at",
        kind: Kind::Time,
        shown: false,
    },
    Column {
        key: "must_change_password",
        label: "Must change password",
        sql: "u.must_change_password",
        kind: Kind::Bool,
        shown: false,
    },
];

static DEF: ListDef = ListDef {
    code: "users",
    title: "Users",
    from: "users u",
    id: "u.pkid",
    live: None,
    columns: &COLUMNS,
    sort: &[("display_name", false), ("started_at", true)],
};

static FIELDS: [Field; 7] = [
    Field {
        name: "display_name",
        label: "Name",
        kind: FieldKind::Text(200),
        required: true,
        help: "",
    },
    Field {
        name: "login_name",
        label: "Login name",
        kind: FieldKind::Text(64),
        required: true,
        help: "Lower case letters, digits, dots, dashes, underscores or @. Stored in lower case.",
    },
    Field {
        name: "email",
        label: "Email",
        kind: FieldKind::Text(320),
        required: false,
        help: "For notifications only; people sign in with their login name.",
    },
    Field {
        name: "time_zone_id",
        label: "Time zone",
        kind: FieldKind::Choice,
        required: true,
        help: "Times are shown to this person in this zone.",
    },
    Field {
        name: "can_login",
        label: "Can sign in (untick for someone who is tracked but never signs in)",
        kind: FieldKind::Bool,
        required: false,
        help: "",
    },
    Field {
        name: "started_at",
        label: "Started",
        kind: FieldKind::Time,
        required: true,
        help: "",
    },
    Field {
        name: "ended_at",
        label: "Leaves (access stops at this time)",
        kind: FieldKind::Time,
        required: false,
        help: "Setting it also ends their admin or auditor role and group memberships then.",
    },
];

fn explain(constraint: &str) -> Option<&'static str> {
    Some(match constraint {
        "users_login_name_format" => {
            "A login name is 1 to 64 lower-case letters, digits, dots, dashes, underscores or @, \
             starting with a letter or digit."
        }
        "users_login_no_overlap" => "Someone else has that login name for some of that time.",
        "users_dates_ok" | "system_roles_dates_ok" => "The end must be after the start.",
        "users_display_name_present" => "Give a name.",
        "users_no_password_unless_login" => {
            "Someone who can't sign in can't have a password. Tick 'Can sign in' first."
        }
        "system_roles_inside_employment" => {
            "A role must sit inside the person's time with the company. Check its dates, or \
             change the role first."
        }
        "group_members_inside_employment" => {
            "A group membership falls outside those dates. End or change it on the group first."
        }
        "crew_members_inside_employment" => {
            "A crew membership falls outside those dates. Change it on Crew members first."
        }
        "appointment_people_inside_employment" => {
            "This person is booked on an appointment outside those dates. Cancel that booking \
             first."
        }
        "system_roles_one_at_a_time" => {
            "This person already holds a role for some of that time. A person is admin or \
             auditor, never both, and holds each once at a time."
        }
        _ => return None,
    })
}

impl ListResource for Users {
    const PATH: &'static str = PATH;
    const DEF: &'static ListDef = &DEF;

    fn can_view(access: &Access) -> bool {
        access.is_admin()
    }

    fn can_insert(access: &Access) -> bool {
        access.is_admin()
    }
}

impl Resource for Users {
    const NOUN: &'static str = "user";
    const FIELDS: &'static [Field] = &FIELDS;
    const ARCHIVE: Option<&'static str> = None;

    async fn choices(
        conn: &mut PgConnection,
        _access: &Access,
    ) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
        let zones = sqlx::query!("SELECT pkid, code FROM time_zones WHERE is_active ORDER BY code")
            .fetch_all(conn)
            .await?;
        Ok(HashMap::from([(
            "time_zone_id",
            zones.into_iter().map(|z| choice(z.pkid, z.code)).collect(),
        )]))
    }

    async fn new_values(
        conn: &mut PgConnection,
        signed_in: &SignedIn,
    ) -> Result<HashMap<String, String>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT pkid::text AS "zone!", to_char(now() AT TIME ZONE code, $2) AS "now!"
                 FROM time_zones WHERE code = $1"#,
            signed_in.user.time_zone,
            INPUT_TIME
        )
        .fetch_optional(conn)
        .await?;
        let mut values = HashMap::from([("can_login".to_string(), "true".to_string())]);
        if let Some(row) = row {
            values.insert("time_zone_id".into(), row.zone);
            values.insert("started_at".into(), row.now);
        }
        Ok(values)
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT display_name, login_name, coalesce(email, '') AS "email!",
                      time_zone_id::text AS "time_zone_id!", can_login,
                      to_char(started_at AT TIME ZONE $2, $3) AS "started_at!",
                      coalesce(to_char(ended_at AT TIME ZONE $2, $3), '') AS "ended_at!"
                 FROM users WHERE pkid = $1"#,
            id,
            zone,
            INPUT_TIME
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.display_name.clone(),
            values: HashMap::from([
                ("display_name".into(), r.display_name),
                ("login_name".into(), r.login_name),
                ("email".into(), r.email),
                ("time_zone_id".into(), r.time_zone_id),
                ("can_login".into(), r.can_login.to_string()),
                ("started_at".into(), r.started_at),
                ("ended_at".into(), r.ended_at),
            ]),
        }))
    }

    /// A new user has no password: an admin sets a temporary one on their page.
    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar!(
            "INSERT INTO users (display_name, login_name, email, time_zone_id, can_login,
                                must_change_password, started_at, ended_at)
             VALUES ($1, $2, $3, $4, $5, TRUE, $6, $7)
             RETURNING pkid",
            input.text("display_name"),
            normalize_login_name(&input.text("login_name")),
            input.opt_text("email"),
            input.id("time_zone_id"),
            input.bool("can_login"),
            input.time("started_at"),
            input.time("ended_at"),
        )
        .fetch_one(conn)
        .await
    }

    /// Leaving ends the person's admin or auditor role, group and crew memberships at the same time,
    /// in the same transaction, so nothing runs past their employment.
    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        if let Some(end) = input.time("ended_at") {
            sqlx::query!(
                "UPDATE system_roles SET ends_at = $2
                  WHERE user_id = $1 AND starts_at < $2 AND (ends_at IS NULL OR ends_at > $2)",
                id,
                end
            )
            .execute(&mut *conn)
            .await?;
            sqlx::query!(
                "UPDATE group_members SET ends_at = $2
                  WHERE user_id = $1 AND starts_at < $2 AND (ends_at IS NULL OR ends_at > $2)",
                id,
                end
            )
            .execute(&mut *conn)
            .await?;
            sqlx::query!(
                "UPDATE crew_members SET ends_at = $2
                  WHERE user_id = $1 AND starts_at < $2 AND (ends_at IS NULL OR ends_at > $2)",
                id,
                end
            )
            .execute(&mut *conn)
            .await?;
        }
        if !input.bool("can_login") {
            passkeys::remove_all(&mut *conn, id).await?;
        }
        sqlx::query!(
            "UPDATE users
                SET display_name = $2, login_name = $3, email = $4, time_zone_id = $5,
                    can_login = $6, password_hash = CASE WHEN $6 THEN password_hash END,
                    totp_secret_enc = CASE WHEN $6 THEN totp_secret_enc END,
                    totp_confirmed_at = CASE WHEN $6 THEN totp_confirmed_at END,
                    totp_last_step = CASE WHEN $6 THEN totp_last_step END,
                    started_at = $7, ended_at = $8
              WHERE pkid = $1",
            id,
            input.text("display_name"),
            normalize_login_name(&input.text("login_name")),
            input.opt_text("email"),
            input.id("time_zone_id"),
            input.bool("can_login"),
            input.time("started_at"),
            input.time("ended_at"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    fn explain(constraint: &str) -> Option<&'static str> {
        explain(constraint)
    }

    async fn page(ctx: PageContext<'_>) -> Result<Response, AppError> {
        let mut conn = ctx.pool.acquire().await?;
        let zone = ctx.signed_in.user.time_zone.as_str();
        let account = sqlx::query!(
            r#"SELECT password_hash IS NOT NULL AS "has_password!", must_change_password,
                      can_login, locked_reason,
                      totp_confirmed_at IS NOT NULL OR EXISTS (SELECT 1 FROM passkeys p
                          WHERE p.user_id = users.pkid AND p.archived_at IS NULL)
                          AS "two_factor!",
                      to_char(locked_at AT TIME ZONE $2, $3) AS locked_at,
                      coalesce(locked_until > now(), false) AS "locked_out!",
                      to_char(last_login_at AT TIME ZONE $2, $3) AS last_login_at,
                      employment @> now() AS "current!"
                 FROM users WHERE pkid = $1"#,
            ctx.id,
            zone,
            SHOW_TIME
        )
        .fetch_one(&mut *conn)
        .await?;
        let roles = sqlx::query_as!(
            RoleRow,
            r#"SELECT pkid, role,
                      to_char(starts_at AT TIME ZONE $2, $3) AS "starts!",
                      coalesce(to_char(ends_at AT TIME ZONE $2, $3), '') AS "ends!",
                      tstzrange(starts_at, ends_at, '[)') @> now() AS "current!"
                 FROM system_roles WHERE user_id = $1 ORDER BY starts_at DESC"#,
            ctx.id,
            zone,
            SHOW_TIME
        )
        .fetch_all(&mut *conn)
        .await?;
        let groups = sqlx::query_as!(
            GroupRow,
            r#"SELECT g.pkid, g.name,
                      to_char(gm.starts_at AT TIME ZONE $2, $3) AS "starts!",
                      coalesce(to_char(gm.ends_at AT TIME ZONE $2, $3), '') AS "ends!",
                      tstzrange(gm.starts_at, gm.ends_at, '[)') @> now() AS "current!"
                 FROM group_members gm JOIN groups g ON g.pkid = gm.group_id
                WHERE gm.user_id = $1 AND g.archived_at IS NULL
                ORDER BY gm.starts_at DESC"#,
            ctx.id,
            zone,
            SHOW_TIME
        )
        .fetch_all(&mut *conn)
        .await?;
        let now = sqlx::query_scalar!(
            r#"SELECT to_char(now() AT TIME ZONE $1, $2) AS "now!""#,
            zone,
            INPUT_TIME
        )
        .fetch_one(&mut *conn)
        .await?;
        drop(conn);
        render(UserPage {
            title: ctx.record.title,
            path: PATH,
            id: ctx.id,
            form: ctx.form,
            notice: ctx.notice,
            csrf_token: ctx.csrf_token.to_string(),
            has_password: account.has_password,
            must_change_password: account.must_change_password,
            can_login: account.can_login,
            locked_at: account.locked_at,
            locked_reason: account.locked_reason,
            locked_out: account.locked_out,
            two_factor: account.two_factor,
            own_page: ctx.signed_in.user.pkid == ctx.id,
            last_login_at: account.last_login_at,
            current: account.current,
            roles,
            groups,
            now,
        })
    }
}

struct RoleRow {
    pkid: Uuid,
    role: String,
    starts: String,
    ends: String,
    current: bool,
}

struct GroupRow {
    pkid: Uuid,
    name: String,
    starts: String,
    ends: String,
    current: bool,
}

#[derive(Template)]
#[template(path = "admin/user.html")]
struct UserPage {
    title: String,
    path: &'static str,
    id: Uuid,
    form: FormView,
    notice: Option<&'static str>,
    csrf_token: String,
    has_password: bool,
    must_change_password: bool,
    can_login: bool,
    locked_at: Option<String>,
    locked_reason: Option<String>,
    locked_out: bool,
    two_factor: bool,
    own_page: bool,
    last_login_at: Option<String>,
    current: bool,
    roles: Vec<RoleRow>,
    groups: Vec<GroupRow>,
    now: String,
}

#[derive(Template)]
#[template(path = "admin/temporary_password.html")]
struct TemporaryPasswordPage {
    path: &'static str,
    id: Uuid,
    display_name: String,
    login_name: String,
    password: String,
    csrf_token: String,
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(&format!("{PATH}/{{id}}/password"), post(temporary_password))
        .route(
            &format!("{PATH}/{{id}}/two-factor/reset"),
            post(reset_two_factor),
        )
        .route(&format!("{PATH}/{{id}}/lock"), post(lock))
        .route(&format!("{PATH}/{{id}}/unlock"), post(unlock))
        .route(&format!("{PATH}/{{id}}/roles"), post(add_role))
        .route(
            &format!("{PATH}/{{id}}/roles/{{role_id}}/end"),
            post(end_role),
        )
}

/// Sets a random temporary password and shows it once, on this response only. The person must
/// choose their own at their next sign-in, and every session they have ends.
async fn temporary_password(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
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
    let temporary = password::temporary();
    let user = sqlx::query!(
        "UPDATE users
            SET password_hash = $2, must_change_password = TRUE, password_changed_at = now(),
                failed_logins = 0, locked_until = NULL
          WHERE pkid = $1 AND can_login
        RETURNING display_name, login_name",
        id,
        generate_hash(&temporary)
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(user) = user else {
        drop(tx);
        return crud::record_page::<Users>(
            &state.pool,
            &signed_in,
            &form.csrf_token,
            id,
            None,
            Some(
                "Someone who can't sign in can't have a password. Tick 'Can sign in' first.".into(),
            ),
        )
        .await;
    };
    audit::record(
        &mut tx,
        &meta,
        Event {
            action: "auth.password_reset",
            actor: Some(signed_in.user.pkid),
            user: Some(id),
            details: json!({ "login_name": user.login_name }),
        },
    )
    .await?;
    tx.commit().await?;
    render(TemporaryPasswordPage {
        path: PATH,
        id,
        display_name: user.display_name,
        login_name: user.login_name,
        password: temporary,
        csrf_token: form.csrf_token,
    })
}

/// Forgets someone's two-factor secret and passkeys, for a lost phone. Their password still works, and every
/// session they have ends. Not for your own account: that asks for your password, on your own
/// two-factor page.
async fn reset_two_factor(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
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
    if id == signed_in.user.pkid {
        return Err(AppError::Forbidden);
    }
    if two_factor::reset(&mut tx, id).await? {
        audit::record(
            &mut tx,
            &meta,
            Event {
                action: "auth.two_factor_reset",
                actor: Some(signed_in.user.pkid),
                user: Some(id),
                details: json!({}),
            },
        )
        .await?;
        tx.commit().await?;
    }
    Ok(Redirect::to(&format!("{PATH}/{id}?notice=saved")).into_response())
}

#[derive(Debug, Deserialize)]
struct LockForm {
    csrf_token: String,
    #[serde(default)]
    reason: String,
}

async fn lock(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    Form(form): Form<LockForm>,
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
    let reason = form.reason.trim();
    let result = async {
        sqlx::query!(
            "UPDATE users SET locked_at = now(), locked_reason = $2
              WHERE pkid = $1 AND locked_at IS NULL",
            id,
            (!reason.is_empty()).then_some(reason)
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await
    }
    .await;
    crud::after_action::<Users>(
        &state.pool,
        &signed_in,
        &form.csrf_token,
        id,
        result,
        explain,
    )
    .await
}

async fn unlock(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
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
    // Clears an admin's lock and any automatic lockout.
    sqlx::query!(
        "UPDATE users SET locked_at = NULL, locked_reason = NULL, locked_until = NULL,
                          failed_logins = 0
          WHERE pkid = $1",
        id
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Redirect::to(&format!("{PATH}/{id}?notice=saved")).into_response())
}

#[derive(Debug, Deserialize)]
struct RoleForm {
    csrf_token: String,
    role: String,
    starts_at: String,
    #[serde(default)]
    ends_at: String,
}

/// Makes the person an admin or auditor from a start to an optional end.
async fn add_role(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    Form(form): Form<RoleForm>,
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
        crud::record_page::<Users>(
            &state.pool,
            &signed_in,
            &form.csrf_token,
            id,
            None,
            Some(message.to_string()),
        )
    };
    if !matches!(form.role.as_str(), "admin" | "auditor") {
        return Err(AppError::BadRequest);
    }
    let Some(starts) = tz::parse_local(&form.starts_at) else {
        return again("Give the role a start date and time.").await;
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
        sqlx::query!(
            "INSERT INTO system_roles (user_id, role, starts_at, ends_at, employment)
             SELECT pkid, $2, $3, $4, employment FROM users WHERE pkid = $1",
            id,
            form.role,
            utc[0],
            utc.get(1).copied(),
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await
    }
    .await;
    crud::after_action::<Users>(
        &state.pool,
        &signed_in,
        &form.csrf_token,
        id,
        result,
        explain,
    )
    .await
}

/// Ends a running admin or auditor role now. The database refuses if that would leave no
/// admin who can sign in.
async fn end_role(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path((id, role_id)): Path<(Uuid, Uuid)>,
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
            "UPDATE system_roles SET ends_at = now()
              WHERE pkid = $1 AND user_id = $2 AND starts_at < now()
                AND (ends_at IS NULL OR ends_at > now())",
            role_id,
            id
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await
    }
    .await;
    crud::after_action::<Users>(
        &state.pool,
        &signed_in,
        &form.csrf_token,
        id,
        result,
        explain,
    )
    .await
}
