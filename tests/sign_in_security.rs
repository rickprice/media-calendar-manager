//! Two-factor sign-in, the sign-in limit by IP address and the browser security headers, end to
//! end through the router.

mod common;

use std::net::{IpAddr, SocketAddr};

use axum::{
    body::Body,
    extract::ConnectInfo,
    http::{header, HeaderMap, Request, StatusCode},
};
use common::*;
use media_calendar_manager::{
    audit::RequestMeta,
    auth::{self, SignIn, MAX_FAILED_LOGINS, MAX_FAILED_PER_IP},
    bootstrap::{reset_two_factor, BootstrapError},
    build_router,
    models::Credentials,
    two_factor::{code_at, step_now},
    Config,
};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

/// Someone with two-factor on who isn't an admin.
async fn sam(pool: &PgPool) -> Uuid {
    let mut tx = audit_tx(pool).await;
    let user = add_user(&mut tx, "sam").await;
    turn_on_two_factor(&mut tx, user).await;
    tx.commit().await.unwrap();
    user
}

fn wrong_code() -> String {
    let now = step_now();
    (0..)
        .map(|n| format!("{n:06}"))
        .find(|code| (now - 2..now + 4).all(|step| code_at(TOTP_SECRET, step) != *code))
        .unwrap()
}

async fn events(pool: &PgPool, action: &str) -> Vec<serde_json::Value> {
    sqlx::query_scalar!(
        r#"SELECT changes AS "c!" FROM audit_events WHERE action = $1 ORDER BY pkid"#,
        action
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

/// The secret on the set-up page, as an authenticator app reads it.
fn secret_on(page: &Page) -> Vec<u8> {
    let start = page.body.find("<code>").expect("the key to type in") + 6;
    let end = start + page.body[start..].find('<').unwrap();
    let mut bits = String::new();
    for c in page.body[start..end].chars().filter(|c| *c != ' ') {
        let value = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567".find(c).unwrap();
        bits.push_str(&format!("{value:05b}"));
    }
    bits.as_bytes()
        .chunks_exact(8)
        .map(|byte| u8::from_str_radix(std::str::from_utf8(byte).unwrap(), 2).unwrap())
        .collect()
}

async fn set_up(browser: &mut Browser) -> (Page, Vec<u8>) {
    let token = browser.get("/account/two-factor").await.csrf_token();
    let page = browser
        .post(
            "/account/two-factor/start",
            &[("current_password", GOOD_PASSWORD), ("csrf_token", &token)],
        )
        .await;
    let secret = secret_on(&page);
    (page, secret)
}

// ===== Two-factor =====

#[sqlx::test]
async fn an_admin_must_set_up_two_factor_before_anything_else(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let ada = add_user(&mut tx, "ada").await;
    add_system_role(&mut tx, ada, "admin").await;
    tx.commit().await.unwrap();

    let mut browser = Browser::new(&pool).await;
    browser.sign_in("ada", GOOD_PASSWORD).await;
    for path in ["/dashboard", "/admin/users", "/activity"] {
        let page = browser.get(path).await;
        assert_eq!(page.location.as_deref(), Some("/account/two-factor"));
    }

    // Wrong password: no secret is made.
    let page = browser.get("/account/two-factor").await;
    assert!(page.body.contains("Admins must have two-factor sign-in"));
    let page = browser
        .post(
            "/account/two-factor/start",
            &[
                ("current_password", "nope nope nope"),
                ("csrf_token", &page.csrf_token()),
            ],
        )
        .await;
    assert!(page.body.contains("Your current password is wrong."));

    let (page, secret) = set_up(&mut browser).await;
    assert!(page.body.contains("data:image/svg+xml;base64,"));
    assert_eq!(secret.len(), 20);
    let page = browser
        .post(
            "/account/two-factor/confirm",
            &[("code", "abc"), ("csrf_token", &page.csrf_token())],
        )
        .await;
    assert!(page.body.contains("That code is wrong"));
    assert_eq!(secret_on(&page), secret, "the same key to try again with");
    let code = code_at(&secret, step_now());
    let page = browser
        .post(
            "/account/two-factor/confirm",
            &[("code", &code), ("csrf_token", &page.csrf_token())],
        )
        .await;
    assert_eq!(page.location.as_deref(), Some("/dashboard"));
    assert_eq!(browser.get("/admin/users").await.status, StatusCode::OK);
    assert_eq!(events(&pool, "auth.two_factor_on").await.len(), 1);

    // Neither the database nor the audit log holds the secret readable.
    let stored = sqlx::query_scalar!("SELECT totp_secret_enc FROM users WHERE pkid = $1", ada)
        .fetch_one(&pool)
        .await
        .unwrap()
        .unwrap();
    assert!(!stored.windows(20).any(|part| part == secret));
    assert!(events(&pool, "users.update")
        .await
        .iter()
        .filter_map(|changes| changes.get("totp_secret_enc"))
        .all(|change| change.to_string().contains("hidden")));
}

#[sqlx::test]
async fn signing_in_needs_the_password_and_then_a_fresh_code(pool: PgPool) {
    let user = sam(&pool).await;
    let mut browser = Browser::new(&pool).await;
    assert_eq!(
        browser.get("/login/code").await.location.as_deref(),
        Some("/login"),
        "no code page without a password first"
    );
    let page = browser.sign_in_password("sam", GOOD_PASSWORD).await;
    assert_eq!(page.location.as_deref(), Some("/login/code"));
    // The password alone opens nothing.
    for path in ["/dashboard", "/account/password", "/account/two-factor"] {
        let page = browser.get(path).await;
        assert_eq!(page.location.as_deref(), Some("/login"), "{path}");
    }
    assert!(events(&pool, "auth.login").await.is_empty());

    let page = browser.type_code(&wrong_code()).await;
    assert!(page.body.contains("That code is wrong"));
    let code = code_at(TOTP_SECRET, step_now());
    let page = browser.type_code(&code).await;
    assert_eq!(page.location.as_deref(), Some("/dashboard"));
    assert_eq!(browser.get("/dashboard").await.status, StatusCode::OK);
    assert_eq!(
        events(&pool, "auth.login").await[0]["with"],
        "password and code"
    );
    let failed = sqlx::query_scalar!("SELECT failed_logins FROM users WHERE pkid = $1", user)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(failed, 0);

    // Someone who saw that code can't use it again.
    let mut other = Browser::new(&pool).await;
    other.sign_in_password("sam", GOOD_PASSWORD).await;
    let page = other.type_code(&code).await;
    assert!(page.body.contains("wrong or already used"));
    let page = other.type_code(&code_at(TOTP_SECRET, step_now() + 1)).await;
    assert_eq!(page.location.as_deref(), Some("/dashboard"));
}

#[sqlx::test]
async fn wrong_codes_lock_the_account_even_with_the_password_retyped(pool: PgPool) {
    sam(&pool).await;
    let mut browser = Browser::new(&pool).await;
    for n in 1..=MAX_FAILED_LOGINS {
        // Typing the right password again doesn't clear the count.
        browser.sign_in_password("sam", GOOD_PASSWORD).await;
        let page = browser.type_code(&wrong_code()).await;
        assert_eq!(
            page.body.contains("Too many wrong codes"),
            n == MAX_FAILED_LOGINS
        );
    }
    assert_eq!(events(&pool, "auth.lockout").await.len(), 1);
    let failed = events(&pool, "auth.login_failed").await;
    assert!(failed.iter().all(|event| event["reason"] == "wrong_code"));
    let page = browser.sign_in("sam", GOOD_PASSWORD).await;
    assert!(page.body.contains("Login name or password is wrong."));
}

#[sqlx::test]
async fn a_password_changed_or_a_lock_set_before_the_code_ends_the_sign_in(pool: PgPool) {
    let user = sam(&pool).await;
    for change in [
        "UPDATE users SET password_hash = replace(password_hash, 'p=1$', 'p=1$A') WHERE pkid = $1",
        "UPDATE users SET locked_at = now() WHERE pkid = $1",
    ] {
        let mut browser = Browser::new(&pool).await;
        let mut tx = audit_tx(&pool).await;
        sqlx::query("UPDATE users SET password_hash = $2 WHERE pkid = $1")
            .bind(user)
            .bind(password_auth::generate_hash(GOOD_PASSWORD))
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        browser.sign_in_password("sam", GOOD_PASSWORD).await;
        let mut tx = audit_tx(&pool).await;
        sqlx::query(change)
            .bind(user)
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let page = browser.type_code(&code_at(TOTP_SECRET, step_now())).await;
        assert!(page.body.contains("Login name or password is wrong."));
        assert_eq!(
            browser.get("/dashboard").await.location.as_deref(),
            Some("/login")
        );
    }
}

#[sqlx::test]
async fn the_code_must_follow_the_password_within_minutes(pool: PgPool) {
    sam(&pool).await;
    let creds = Credentials {
        login_name: "sam".into(),
        password: GOOD_PASSWORD.into(),
        meta: meta(),
    };
    let SignIn::NeedsCode(mut accepted) = auth::sign_in(&pool, &creds).await.unwrap() else {
        panic!("two-factor is on");
    };
    accepted.at -= chrono::Duration::minutes(auth::CODE_MINUTES + 1);
    let code = code_at(TOTP_SECRET, step_now());
    let outcome = auth::sign_in_code(&pool, &two_factor_key(), &accepted, &code, &meta())
        .await
        .unwrap();
    assert!(matches!(outcome, auth::CodeSignIn::StartAgain(_)));
}

#[sqlx::test]
async fn turning_two_factor_on_or_off_ends_other_sessions(pool: PgPool) {
    let (_, mut here) = plain_browser(&pool, "sam").await;
    let mut there = Browser::new(&pool).await;
    there.sign_in("sam", GOOD_PASSWORD).await;

    let (page, secret) = set_up(&mut here).await;
    let code = code_at(&secret, step_now());
    here.post(
        "/account/two-factor/confirm",
        &[("code", &code), ("csrf_token", &page.csrf_token())],
    )
    .await;
    assert_eq!(here.get("/dashboard").await.status, StatusCode::OK);
    assert_eq!(
        there.get("/dashboard").await.location.as_deref(),
        Some("/login")
    );

    // Off again, with the password.
    let page = here.get("/account/two-factor").await;
    assert!(page.body.contains("It is on"));
    let page = here
        .post(
            "/account/two-factor/off",
            &[
                ("current_password", "nope nope nope"),
                ("csrf_token", &page.csrf_token()),
            ],
        )
        .await;
    assert!(page.body.contains("Your current password is wrong."));
    here.post(
        "/account/two-factor/off",
        &[
            ("current_password", GOOD_PASSWORD),
            ("csrf_token", &page.csrf_token()),
        ],
    )
    .await;
    assert_eq!(here.get("/dashboard").await.status, StatusCode::OK);
    let page = there.sign_in_password("sam", GOOD_PASSWORD).await;
    assert_eq!(page.location.as_deref(), Some("/dashboard"));
}

#[sqlx::test]
async fn an_admin_resets_someone_elses_two_factor_but_not_their_own(pool: PgPool) {
    let sam = sam(&pool).await;
    let (ada, mut admin) = admin_browser(&pool, "ada").await;
    let page = admin.get(&format!("/admin/users/{sam}")).await;
    assert!(page.body.contains("Reset two-factor sign-in"));
    let fields = [("csrf_token", page.csrf_token())];
    let fields = [(fields[0].0, fields[0].1.as_str())];
    let own = admin
        .post(&format!("/admin/users/{ada}/two-factor/reset"), &fields)
        .await;
    assert_eq!(own.status, StatusCode::FORBIDDEN);
    admin
        .post(&format!("/admin/users/{sam}/two-factor/reset"), &fields)
        .await;
    assert_eq!(events(&pool, "auth.two_factor_reset").await.len(), 1);
    let mut browser = Browser::new(&pool).await;
    let page = browser.sign_in_password("sam", GOOD_PASSWORD).await;
    assert_eq!(page.location.as_deref(), Some("/dashboard"));

    // Only admins.
    let token = browser.get("/dashboard").await.csrf_token();
    let page = browser
        .post(
            &format!("/admin/users/{ada}/two-factor/reset"),
            &[("csrf_token", &token)],
        )
        .await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);
}

#[sqlx::test]
async fn the_server_command_resets_two_factor(pool: PgPool) {
    sam(&pool).await;
    reset_two_factor(&pool, "Sam").await.unwrap();
    assert!(matches!(
        reset_two_factor(&pool, "sam").await,
        Err(BootstrapError::NoTwoFactor)
    ));
    let mut browser = Browser::new(&pool).await;
    let page = browser.sign_in_password("sam", GOOD_PASSWORD).await;
    assert_eq!(page.location.as_deref(), Some("/dashboard"));
}

#[sqlx::test]
async fn the_database_refuses_half_set_two_factor(pool: PgPool) {
    let user = sam(&pool).await;
    for (sql, rule) in [
        (
            "UPDATE users SET totp_last_step = NULL WHERE pkid = $1",
            "users_totp_on_has_last_step",
        ),
        (
            "UPDATE users SET totp_secret_enc = NULL WHERE pkid = $1",
            "users_totp_needs_secret",
        ),
        (
            "UPDATE users SET can_login = FALSE, password_hash = NULL WHERE pkid = $1",
            "users_no_totp_unless_login",
        ),
    ] {
        let mut tx = audit_tx(&pool).await;
        let result = sqlx::query(sql).bind(user).execute(&mut *tx).await;
        assert!(refusal(result).contains(rule), "{sql}");
    }
}

#[sqlx::test]
async fn an_admin_can_still_untick_can_sign_in_for_someone_with_two_factor(pool: PgPool) {
    let sam = sam(&pool).await;
    let (_, mut admin) = admin_browser(&pool, "ada").await;
    let zone = sqlx::query_scalar!(
        r#"SELECT time_zone_id::text AS "z!" FROM users WHERE pkid = $1"#,
        sam
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let uri = format!("/admin/users/{sam}");
    let token = admin.get(&uri).await.csrf_token();
    let page = admin
        .post(
            &uri,
            &[
                ("csrf_token", &token),
                ("display_name", "Sam"),
                ("login_name", "sam"),
                ("time_zone_id", &zone),
                ("started_at", "2026-01-01T00:00"),
            ],
        )
        .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
}

// ===== The limit by address =====

fn creds(login_name: &str, password: &str, ip: &str) -> Credentials {
    Credentials {
        login_name: login_name.into(),
        password: password.into(),
        meta: RequestMeta {
            ip: Some(ip.parse().unwrap()),
            ..meta()
        },
    }
}

/// `n` failures in the log from `ip` just now, without the cost of real attempts.
async fn failures(pool: &PgPool, ip: &str, n: i64) {
    let mut tx = audit_tx(pool).await;
    sqlx::query!(
        "INSERT INTO audit_events (action, changes, ip_address)
         SELECT 'auth.login_failed', '{}', $1::text::inet FROM generate_series(1, $2::bigint)",
        ip,
        n
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

#[sqlx::test]
async fn an_address_with_too_many_failures_is_refused_whatever_it_types(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    add_user(&mut tx, "sam").await;
    tx.commit().await.unwrap();
    let bad = "198.51.100.7";
    failures(&pool, bad, MAX_FAILED_PER_IP - 1).await;
    // One below the limit, the right password still works.
    let outcome = auth::sign_in(&pool, &creds("sam", GOOD_PASSWORD, bad)).await;
    assert!(matches!(outcome, Ok(SignIn::Done(_))));

    let outcome = auth::sign_in(&pool, &creds("ghost", "guess", bad)).await;
    assert!(matches!(outcome, Ok(SignIn::Refused)));
    assert_eq!(events(&pool, "auth.address_blocked").await.len(), 1);
    for _ in 0..3 {
        let outcome = auth::sign_in(&pool, &creds("sam", GOOD_PASSWORD, bad)).await;
        assert!(matches!(outcome, Ok(SignIn::TooManyFromAddress)));
    }
    // Refusing adds nothing to the log.
    let logged = events(&pool, "auth.login_failed").await.len() as i64;
    assert_eq!(logged, MAX_FAILED_PER_IP);
    assert_eq!(events(&pool, "auth.address_blocked").await.len(), 1);

    // Everyone else signs in as usual.
    let outcome = auth::sign_in(&pool, &creds("sam", GOOD_PASSWORD, "198.51.100.8")).await;
    assert!(matches!(outcome, Ok(SignIn::Done(_))));
}

#[sqlx::test]
async fn an_ipv6_network_shares_one_limit(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    add_user(&mut tx, "sam").await;
    tx.commit().await.unwrap();
    failures(&pool, "2001:db8:0:1:aaaa::1", MAX_FAILED_PER_IP).await;
    let same = auth::sign_in(&pool, &creds("sam", GOOD_PASSWORD, "2001:db8:0:1::2")).await;
    assert!(matches!(same, Ok(SignIn::TooManyFromAddress)));
    let next = auth::sign_in(&pool, &creds("sam", GOOD_PASSWORD, "2001:db8:0:2::2")).await;
    assert!(matches!(next, Ok(SignIn::Done(_))));
}

#[sqlx::test]
async fn failures_stop_counting_after_the_window(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    add_user(&mut tx, "sam").await;
    tx.commit().await.unwrap();
    let ip = "198.51.100.7";
    failures(&pool, ip, MAX_FAILED_PER_IP).await;
    // The log can't be changed, so age it with its guard off, as a database owner could.
    for sql in [
        "ALTER TABLE audit_events DISABLE TRIGGER append_only",
        "UPDATE audit_events SET occurred_at = now() - interval '16 minutes'",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    let outcome = auth::sign_in(&pool, &creds("sam", GOOD_PASSWORD, ip)).await;
    assert!(matches!(outcome, Ok(SignIn::Done(_))));
}

/// A request arriving from `peer`, with a proxy's headers.
fn from(peer: &str, uri: &str, headers: &[(&'static str, &str)]) -> Request<Body> {
    let mut request = Request::builder().uri(uri).body(Body::empty()).unwrap();
    let peer: IpAddr = peer.parse().unwrap();
    request
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::new(peer, 4000)));
    for (name, value) in headers {
        request.headers_mut().insert(*name, value.parse().unwrap());
    }
    request
}

#[sqlx::test]
async fn behind_a_proxy_only_the_guessers_address_is_blocked(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    add_user(&mut tx, "sam").await;
    tx.commit().await.unwrap();
    failures(&pool, "198.51.100.7", MAX_FAILED_PER_IP).await;
    // Even a proxy that names nobody doesn't shut everyone out.
    failures(&pool, "127.0.0.1", MAX_FAILED_PER_IP).await;

    for (forwarded, status) in [
        (Some("198.51.100.7"), StatusCode::TOO_MANY_REQUESTS),
        (Some("198.51.100.8"), StatusCode::SEE_OTHER),
        (None, StatusCode::SEE_OTHER),
    ] {
        let mut browser = Browser::new(&pool).await;
        let token = browser.get("/login").await.csrf_token();
        let headers: Vec<_> = forwarded
            .map(|ip| ("x-forwarded-for", ip))
            .into_iter()
            .collect();
        let mut request = from("127.0.0.1", "/login", &headers);
        *request.method_mut() = "POST".parse().unwrap();
        request.headers_mut().insert(
            header::CONTENT_TYPE,
            "application/x-www-form-urlencoded".parse().unwrap(),
        );
        *request.body_mut() = Body::from(
            serde_urlencoded::to_string([
                ("login_name", "sam"),
                ("password", GOOD_PASSWORD),
                ("csrf_token", &token),
            ])
            .unwrap(),
        );
        let page = browser.send(request).await;
        assert_eq!(page.status, status, "{forwarded:?}");
    }
}

// ===== Browser headers =====

async fn headers(pool: &PgPool, tls: bool, request: Request<Body>) -> HeaderMap {
    let config = Config { tls, ..config() };
    let app = build_router(pool.clone(), config).await.unwrap();
    app.oneshot(request).await.unwrap().headers().clone()
}

#[sqlx::test]
async fn every_response_carries_the_security_headers(pool: PgPool) {
    for uri in ["/login", "/dashboard", "/no-such-page"] {
        let headers = headers(&pool, false, from("192.0.2.1", uri, &[])).await;
        let csp = headers[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
        assert!(csp.contains("frame-ancestors 'none'"));
        let scripts = csp
            .split("; ")
            .find(|d| d.starts_with("script-src"))
            .unwrap();
        assert!(!scripts.contains("unsafe"), "no inline scripts");
        assert_eq!(headers[header::REFERRER_POLICY], "same-origin");
        assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    }
}

#[sqlx::test]
async fn hsts_goes_only_to_browsers_on_https(pool: PgPool) {
    let https = [("x-forwarded-proto", "https")];
    let http = [("x-forwarded-proto", "http")];
    for (tls, peer, proxy, sent) in [
        (true, "192.0.2.1", &[][..], true),
        (false, "192.0.2.1", &[][..], false),
        (false, "127.0.0.1", &https[..], true),
        (false, "127.0.0.1", &http[..], false),
        (false, "192.0.2.1", &https[..], false), // not a proxy we trust
    ] {
        let headers = headers(&pool, tls, from(peer, "/login", proxy)).await;
        let found = headers.contains_key(header::STRICT_TRANSPORT_SECURITY);
        assert_eq!(found, sent, "tls {tls}, from {peer}, {proxy:?}");
    }
}
