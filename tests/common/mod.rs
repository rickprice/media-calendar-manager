//! Shared helpers for the integration tests. Each test gets its own fresh database from
//! `sqlx::test`, with every migration applied.
#![allow(dead_code)]

use chrono::{DateTime, Duration, Utc};
use media_calendar_manager::audit::{self, RequestMeta};
use password_auth::generate_hash;
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use uuid::Uuid;

pub const GOOD_PASSWORD: &str = "violet tractor sings at noon";

pub fn meta() -> RequestMeta {
    RequestMeta {
        request_id: Uuid::new_v4(),
        ip: Some([203, 0, 113, 9].into()),
        user_agent: Some("integration-test".to_string()),
    }
}

/// An audit transaction with no actor, as the tests' own setup.
pub async fn audit_tx(pool: &PgPool) -> Transaction<'static, Postgres> {
    audit::begin(pool, None, &meta()).await.unwrap()
}

pub fn days(n: i64) -> DateTime<Utc> {
    Utc::now() + Duration::days(n)
}

/// A login account employed from `started_at` to `ended_at`, with GOOD_PASSWORD.
pub async fn add_user_between(
    conn: &mut PgConnection,
    login_name: &str,
    started_at: DateTime<Utc>,
    ended_at: Option<DateTime<Utc>>,
) -> Uuid {
    sqlx::query_scalar!(
        "INSERT INTO users (login_name, display_name, time_zone_id, started_at, ended_at,
                            password_hash, must_change_password)
         VALUES ($1, initcap($1), (SELECT pkid FROM time_zones WHERE code = 'UTC'), $2, $3, $4, FALSE)
         RETURNING pkid",
        login_name,
        started_at,
        ended_at,
        generate_hash(GOOD_PASSWORD),
    )
    .fetch_one(conn)
    .await
    .unwrap()
}

/// A login account employed since yesterday, open-ended.
pub async fn add_user(conn: &mut PgConnection, login_name: &str) -> Uuid {
    add_user_between(conn, login_name, days(-1), None).await
}

pub async fn add_system_role(conn: &mut PgConnection, user_id: Uuid, role: &str) -> Uuid {
    sqlx::query_scalar!(
        "INSERT INTO system_roles (user_id, role, starts_at, employment)
         SELECT pkid, $2, started_at, employment FROM users WHERE pkid = $1
         RETURNING pkid",
        user_id,
        role
    )
    .fetch_one(conn)
    .await
    .unwrap()
}

pub async fn seeded_admin(pool: &PgPool) -> Uuid {
    sqlx::query_scalar!("SELECT pkid FROM users WHERE login_name = 'admin'")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The database's message for a failed statement, to check which rule refused it.
pub fn refusal<T: std::fmt::Debug>(result: Result<T, sqlx::Error>) -> String {
    match result {
        Ok(value) => panic!("expected the database to refuse, got {value:?}"),
        Err(sqlx::Error::Database(err)) => {
            format!("{} {}", err.message(), err.constraint().unwrap_or_default())
        }
        Err(other) => panic!("expected a database error, got {other}"),
    }
}
