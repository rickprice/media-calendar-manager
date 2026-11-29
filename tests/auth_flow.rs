//! The sign-in pages end to end through the router: CSRF, forced password change, sign-out,
//! and sessions that stop when the account does.

mod common;

use axum::{
    body::Body,
    http::{header, Request, Response, StatusCode},
    Router,
};
use common::*;
use http_body_util::BodyExt;
use media_calendar_manager::{bootstrap::bootstrap_admin, build_router};
use sqlx::PgPool;
use tower::ServiceExt;

/// A browser: keeps its session cookie between requests.
struct Browser {
    app: Router,
    cookie: Option<String>,
}

struct Page {
    status: StatusCode,
    location: Option<String>,
    body: String,
}

impl Page {
    fn csrf_token(&self) -> String {
        let marker = r#"name="csrf_token" value=""#;
        let start = self.body.find(marker).expect("page has a CSRF field") + marker.len();
        let end = start + self.body[start..].find('"').unwrap();
        self.body[start..end].to_string()
    }
}

impl Browser {
    async fn new(pool: &PgPool) -> Self {
        Self {
            app: build_router(pool.clone(), false).await.unwrap(),
            cookie: None,
        }
    }

    async fn send(&mut self, mut request: Request<Body>) -> Page {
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
        let location = response
            .headers()
            .get(header::LOCATION)
            .map(|value| value.to_str().unwrap().to_string());
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        Page {
            status,
            location,
            body: String::from_utf8(bytes.to_vec()).unwrap(),
        }
    }

    async fn get(&mut self, uri: &str) -> Page {
        self.send(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
    }

    async fn post(&mut self, uri: &str, fields: &[(&str, &str)]) -> Page {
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

    async fn sign_in(&mut self, login_name: &str, password: &str) -> Page {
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

async fn sam(pool: &PgPool) -> uuid::Uuid {
    let mut tx = audit_tx(pool).await;
    let user = add_user(&mut tx, "sam").await;
    tx.commit().await.unwrap();
    user
}

#[sqlx::test]
async fn root_and_dashboard_send_strangers_to_sign_in(pool: PgPool) {
    let mut browser = Browser::new(&pool).await;
    assert_eq!(browser.get("/").await.location.as_deref(), Some("/login"));
    let page = browser.get("/dashboard").await;
    assert_eq!(page.status, StatusCode::SEE_OTHER);
    assert_eq!(page.location.as_deref(), Some("/login"));
}

#[sqlx::test]
async fn there_is_no_sign_up(pool: PgPool) {
    let mut browser = Browser::new(&pool).await;
    assert_eq!(browser.get("/register").await.status, StatusCode::NOT_FOUND);
    assert!(!browser.get("/login").await.body.contains("/register"));
}

#[sqlx::test]
async fn a_post_without_the_sessions_csrf_token_is_refused(pool: PgPool) {
    sam(&pool).await;
    let mut browser = Browser::new(&pool).await;
    browser.get("/login").await; // has a session and a token, but sends another one
    let page = browser
        .post(
            "/login",
            &[
                ("login_name", "sam"),
                ("password", GOOD_PASSWORD),
                ("csrf_token", "forged"),
            ],
        )
        .await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);

    // A browser with no session at all is refused too.
    let mut stranger = Browser::new(&pool).await;
    let page = stranger
        .post(
            "/login",
            &[
                ("login_name", "sam"),
                ("password", GOOD_PASSWORD),
                ("csrf_token", ""),
            ],
        )
        .await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);
}

#[sqlx::test]
async fn wrong_name_and_wrong_password_look_the_same(pool: PgPool) {
    sam(&pool).await;
    let mut browser = Browser::new(&pool).await;
    let wrong_password = browser.sign_in("sam", "definitely wrong").await;
    let wrong_name = browser.sign_in("nobody", GOOD_PASSWORD).await;
    assert_eq!(wrong_password.status, StatusCode::OK);
    assert!(wrong_password
        .body
        .contains("Login name or password is wrong."));
    assert!(wrong_name.body.contains("Login name or password is wrong."));
}

#[sqlx::test]
async fn the_first_admin_signs_in_changes_password_and_signs_out(pool: PgPool) {
    let temporary = bootstrap_admin(&pool).await.unwrap();
    let mut browser = Browser::new(&pool).await;

    let page = browser.sign_in("admin", &temporary).await;
    assert_eq!(page.location.as_deref(), Some("/account/password"));

    // Nothing else opens until the password is changed.
    let page = browser.get("/dashboard").await;
    assert_eq!(page.location.as_deref(), Some("/account/password"));

    let form = browser.get("/account/password").await;
    assert!(form.body.contains("Choose your own password"));
    let token = form.csrf_token();
    let page = browser
        .post(
            "/account/password",
            &[
                ("current_password", &temporary),
                ("new_password", "password1234"),
                ("confirm_password", "password1234"),
                ("csrf_token", &token),
            ],
        )
        .await;
    assert!(page.body.contains("too easy to guess"), "{}", page.body);

    let page = browser
        .post(
            "/account/password",
            &[
                ("current_password", &temporary),
                ("new_password", GOOD_PASSWORD),
                ("confirm_password", GOOD_PASSWORD),
                ("csrf_token", &page.csrf_token()),
            ],
        )
        .await;
    assert_eq!(page.location.as_deref(), Some("/dashboard"));

    let dashboard = browser.get("/dashboard").await;
    assert_eq!(dashboard.status, StatusCode::OK);
    assert!(dashboard.body.contains("Administrator"));
    assert!(dashboard.body.contains("(admin)"));
    assert!(dashboard.body.contains("Workflows"));

    let page = browser
        .post("/logout", &[("csrf_token", &dashboard.csrf_token())])
        .await;
    assert_eq!(page.location.as_deref(), Some("/login"));
    assert_eq!(
        browser.get("/dashboard").await.location.as_deref(),
        Some("/login")
    );

    let actions: Vec<String> = sqlx::query_scalar!(
        "SELECT action FROM audit_events WHERE action LIKE 'auth.%' ORDER BY pkid"
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        actions,
        [
            "auth.bootstrap_admin",
            "auth.login",
            "auth.password_changed",
            "auth.logout"
        ]
    );
}

#[sqlx::test]
async fn sign_out_needs_the_csrf_token(pool: PgPool) {
    sam(&pool).await;
    let mut browser = Browser::new(&pool).await;
    browser.sign_in("sam", GOOD_PASSWORD).await;
    let page = browser.post("/logout", &[("csrf_token", "forged")]).await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);
    assert_eq!(browser.get("/dashboard").await.status, StatusCode::OK);
}

#[sqlx::test]
async fn a_person_without_grants_sees_no_screens(pool: PgPool) {
    sam(&pool).await;
    let mut browser = Browser::new(&pool).await;
    assert_eq!(
        browser
            .sign_in("sam", GOOD_PASSWORD)
            .await
            .location
            .as_deref(),
        Some("/dashboard")
    );
    let page = browser.get("/dashboard").await;
    assert!(page
        .body
        .contains("You don't have access to any screens yet."));
    assert!(!page.body.contains("(admin)"));
}

#[sqlx::test]
async fn a_session_stops_on_the_next_click_once_the_account_stops(pool: PgPool) {
    let user = sam(&pool).await;
    let mut browser = Browser::new(&pool).await;
    browser.sign_in("sam", GOOD_PASSWORD).await;
    assert_eq!(browser.get("/dashboard").await.status, StatusCode::OK);

    let mut tx = audit_tx(&pool).await;
    sqlx::query!("UPDATE users SET locked_at = now() WHERE pkid = $1", user)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    assert_eq!(
        browser.get("/dashboard").await.location.as_deref(),
        Some("/login")
    );
}

#[sqlx::test]
async fn changing_the_password_ends_other_sessions(pool: PgPool) {
    sam(&pool).await;
    let mut laptop = Browser::new(&pool).await;
    let mut phone = Browser::new(&pool).await;
    laptop.sign_in("sam", GOOD_PASSWORD).await;
    phone.sign_in("sam", GOOD_PASSWORD).await;

    let token = laptop.get("/account/password").await.csrf_token();
    let new = "copper lantern drifts past seven hills";
    let page = laptop
        .post(
            "/account/password",
            &[
                ("current_password", GOOD_PASSWORD),
                ("new_password", new),
                ("confirm_password", new),
                ("csrf_token", &token),
            ],
        )
        .await;
    assert_eq!(page.location.as_deref(), Some("/dashboard"));

    assert_eq!(laptop.get("/dashboard").await.status, StatusCode::OK);
    assert_eq!(
        phone.get("/dashboard").await.location.as_deref(),
        Some("/login")
    );
}
