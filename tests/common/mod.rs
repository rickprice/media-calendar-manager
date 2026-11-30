//! Shared helpers for the integration tests. Each test gets its own fresh database from
//! `sqlx::test`, with every migration applied.
#![allow(dead_code)]

use axum::{
    body::Body,
    http::{header, Request, Response, StatusCode},
    Router,
};
use chrono::{DateTime, Duration, Utc};
use http_body_util::BodyExt;
use media_calendar_manager::{
    audit::{self, RequestMeta},
    build_router,
};
use password_auth::generate_hash;
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use tower::ServiceExt;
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

/// A browser: keeps its session cookie between requests.
pub struct Browser {
    app: Router,
    cookie: Option<String>,
}

pub struct Page {
    pub status: StatusCode,
    pub location: Option<String>,
    pub content_type: Option<String>,
    pub bytes: Vec<u8>,
    /// The body as text (lossy for binary downloads).
    pub body: String,
}

impl Page {
    /// The first CSRF token on the page.
    pub fn csrf_token(&self) -> String {
        let marker = r#"name="csrf_token" value=""#;
        let start = self.body.find(marker).expect("page has a CSRF field") + marker.len();
        let end = start + self.body[start..].find('"').unwrap();
        self.body[start..end].to_string()
    }
}

impl Browser {
    pub async fn new(pool: &PgPool) -> Self {
        Self {
            app: build_router(pool.clone(), false).await.unwrap(),
            cookie: None,
        }
    }

    pub async fn send(&mut self, mut request: Request<Body>) -> Page {
        if let Some(cookie) = &self.cookie {
            request
                .headers_mut()
                .insert(header::COOKIE, cookie.parse().unwrap());
        }
        let response: Response<Body> = self.app.clone().oneshot(request).await.unwrap();
        if let Some(set) = response.headers().get(header::SET_COOKIE) {
            self.cookie = set.to_str().unwrap().split(';').next().map(str::to_string);
        }
        let status = response.status();
        let header_text = |name| {
            response
                .headers()
                .get(name)
                .map(|value: &header::HeaderValue| value.to_str().unwrap().to_string())
        };
        let location = header_text(header::LOCATION);
        let content_type = header_text(header::CONTENT_TYPE);
        let bytes = response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec();
        Page {
            status,
            location,
            content_type,
            body: String::from_utf8_lossy(&bytes).into_owned(),
            bytes,
        }
    }

    pub async fn get(&mut self, uri: &str) -> Page {
        self.send(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
    }

    pub async fn post(&mut self, uri: &str, fields: &[(&str, &str)]) -> Page {
        let body = serde_urlencoded::to_string(fields).unwrap();
        self.send(
            Request::builder()
                .method("POST")
                .uri(uri)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
    }

    pub async fn sign_in(&mut self, login_name: &str, password: &str) -> Page {
        let token = self.get("/login").await.csrf_token();
        self.post(
            "/login",
            &[
                ("login_name", login_name),
                ("password", password),
                ("csrf_token", &token),
            ],
        )
        .await
    }
}

/// A signed-in admin (not the seeded one) and their browser, ready to use admin pages.
pub async fn admin_browser(pool: &PgPool, login_name: &str) -> (Uuid, Browser) {
    let mut tx = audit_tx(pool).await;
    let user = add_user(&mut tx, login_name).await;
    add_system_role(&mut tx, user, "admin").await;
    tx.commit().await.unwrap();
    let mut browser = Browser::new(pool).await;
    let page = browser.sign_in(login_name, GOOD_PASSWORD).await;
    assert_eq!(page.location.as_deref(), Some("/dashboard"));
    (user, browser)
}

/// A signed-in person with no admin or auditor role.
pub async fn plain_browser(pool: &PgPool, login_name: &str) -> (Uuid, Browser) {
    let mut tx = audit_tx(pool).await;
    let user = add_user(&mut tx, login_name).await;
    tx.commit().await.unwrap();
    let mut browser = Browser::new(pool).await;
    browser.sign_in(login_name, GOOD_PASSWORD).await;
    (user, browser)
}
