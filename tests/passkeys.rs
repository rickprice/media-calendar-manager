//! Passkeys end to end through the router, with a stand-in for the browser and the device that
//! holds the key (the real ones answer the same JSON).

mod common;

use axum::http::StatusCode;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use common::*;
use media_calendar_manager::{
    auth::MAX_FAILED_PER_IP, bootstrap::reset_two_factor, build_router, Config,
};
use ring::{
    rand::SystemRandom,
    signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_ASN1_SIGNING},
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

/// The options each of a page's passkey forms carries.
fn all_options_on(page: &Page) -> Vec<Value> {
    page.body
        .split("data-options=\"")
        .skip(1)
        .map(|rest| {
            let text = rest[..rest.find('"').unwrap()]
                .replace("&#34;", "\"")
                .replace("&quot;", "\"")
                .replace("&#38;", "&");
            serde_json::from_str(&text).unwrap()
        })
        .collect()
}

/// The options a page's first passkey form carries.
fn options_on(page: &Page) -> Value {
    all_options_on(page).swap_remove(0)
}

/// A phone holding one passkey.
struct Device {
    key: EcdsaKeyPair,
    id: Vec<u8>,
    user: String,
    counter: u32,
    /// Where the browser says it is.
    origin: &'static str,
    /// Whether it checked its owner's fingerprint, face or PIN.
    verifies: bool,
}

const PRESENT: u8 = 0x01;
const VERIFIED: u8 = 0x04;
const HAS_KEY: u8 = 0x40;

impl Device {
    fn new() -> Self {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng)
            .unwrap();
        Self {
            key,
            id: Uuid::new_v4().as_bytes().to_vec(),
            user: String::new(),
            counter: 0,
            origin: SITE,
            verifies: true,
        }
    }

    fn data(&mut self, extra_flags: u8) -> Vec<u8> {
        self.counter += 1;
        let verified = if self.verifies { VERIFIED } else { 0 };
        let mut data = Sha256::digest(b"calendar.example.com").to_vec();
        data.push(PRESENT | verified | extra_flags);
        data.extend(self.counter.to_be_bytes());
        data
    }

    fn client(&self, kind: &str, options: &Value) -> Vec<u8> {
        json!({ "type": kind, "challenge": options["challenge"], "origin": self.origin,
                "crossOrigin": false })
        .to_string()
        .into_bytes()
    }

    fn create(&mut self, options: &Value) -> String {
        assert_eq!(options["rp"]["id"], "calendar.example.com");
        assert_eq!(
            options["authenticatorSelection"]["userVerification"],
            "required"
        );
        assert_eq!(options["authenticatorSelection"]["residentKey"], "required");
        self.user = options["user"]["id"].as_str().unwrap().to_string();
        let mut data = self.data(HAS_KEY);
        data.extend([0; 16]);
        data.extend((self.id.len() as u16).to_be_bytes());
        data.extend(&self.id);
        // The public key in COSE: {1: 2, 3: -7, -1: 1, -2: x, -3: y}
        let point = &self.key.public_key().as_ref()[1..];
        data.extend([0xa5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21, 0x58, 0x20]);
        data.extend(&point[..32]);
        data.extend([0x22, 0x58, 0x20]);
        data.extend(&point[32..]);
        // CBOR: {"fmt": "none", "attStmt": {}, "authData": data}
        let mut attestation = vec![0xa3, 0x63];
        attestation.extend(b"fmt\x64none\x67attStmt\xa0\x68authData\x58");
        attestation.push(data.len() as u8);
        attestation.extend(data);
        json!({
            "id": B64.encode(&self.id), "rawId": B64.encode(&self.id), "type": "public-key",
            "clientExtensionResults": {},
            "response": {
                "clientDataJSON": B64.encode(self.client("webauthn.create", options)),
                "attestationObject": B64.encode(attestation),
                "transports": ["internal"],
            },
        })
        .to_string()
    }

    fn get(&mut self, options: &Value) -> String {
        assert_eq!(options["userVerification"], "required");
        let data = self.data(0);
        let client = self.client("webauthn.get", options);
        let signed = [&data[..], &Sha256::digest(&client)].concat();
        let signature = self.key.sign(&SystemRandom::new(), &signed).unwrap();
        json!({
            "id": B64.encode(&self.id), "rawId": B64.encode(&self.id), "type": "public-key",
            "clientExtensionResults": {},
            "response": {
                "clientDataJSON": B64.encode(client),
                "authenticatorData": B64.encode(data),
                "signature": B64.encode(signature.as_ref()),
                "userHandle": self.user,
            },
        })
        .to_string()
    }
}

/// Adds a passkey from the two-factor page.
async fn add_passkey(browser: &mut Browser, name: &str) -> Device {
    let mut device = Device::new();
    let token = browser.get("/account/two-factor").await.csrf_token();
    let page = browser
        .post(
            "/account/passkeys/start",
            &[("current_password", GOOD_PASSWORD), ("csrf_token", &token)],
        )
        .await;
    let answer = device.create(&options_on(&page));
    let page = browser
        .post(
            "/account/passkeys",
            &[
                ("name", name),
                ("credential", &answer),
                ("csrf_token", &page.csrf_token()),
            ],
        )
        .await;
    assert_eq!(page.location.as_deref(), Some("/account/two-factor"));
    device
}

/// Presses "Sign in with a passkey" on the page at `path`.
async fn use_passkey(browser: &mut Browser, path: &str, device: &mut Device) -> Page {
    let page = browser.get(path).await;
    let answer = device.get(&options_on(&page));
    browser
        .post(
            "/login/passkey",
            &[("credential", &answer), ("csrf_token", &page.csrf_token())],
        )
        .await
}

async fn last_refusal(pool: &PgPool) -> String {
    sqlx::query_scalar!(
        r#"SELECT changes->>'reason' AS "r!" FROM audit_events
            WHERE action = 'auth.login_failed' ORDER BY pkid DESC LIMIT 1"#
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test]
async fn an_admin_can_set_up_a_passkey_instead_of_codes_and_sign_in_with_it(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let ada = add_user(&mut tx, "ada").await;
    add_system_role(&mut tx, ada, "admin").await;
    tx.commit().await.unwrap();
    let mut browser = Browser::new(&pool).await;
    browser.sign_in("ada", GOOD_PASSWORD).await;
    assert_eq!(
        browser.get("/dashboard").await.location.as_deref(),
        Some("/account/two-factor")
    );
    let mut phone = add_passkey(&mut browser, "My phone").await;
    assert_eq!(browser.get("/dashboard").await.status, StatusCode::OK);
    let page = browser.get("/account/two-factor").await;
    assert!(page.body.contains("My phone") && page.body.contains("Never"));

    for _ in 0..2 {
        let mut other = Browser::new(&pool).await;
        let page = use_passkey(&mut other, "/login", &mut phone).await;
        assert_eq!(
            page.location.as_deref(),
            Some("/dashboard"),
            "{}",
            page.body
        );
        assert_eq!(other.get("/admin/users").await.status, StatusCode::OK);
    }
    let with = sqlx::query_scalar!(
        r#"SELECT changes->>'with' AS "w!" FROM audit_events
            WHERE action = 'auth.login' AND actor_user_id = $1 ORDER BY pkid DESC LIMIT 1"#,
        ada
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(with, "passkey");
}

#[sqlx::test]
async fn the_phone_buttons_ask_the_browser_for_its_qr_code(pool: PgPool) {
    let (_, mut browser) = plain_browser(&pool, "sam").await;
    let token = browser.get("/account/two-factor").await.csrf_token();
    let page = browser
        .post(
            "/account/passkeys/start",
            &[
                ("current_password", GOOD_PASSWORD),
                ("keep_on", "phone"),
                ("csrf_token", &token),
            ],
        )
        .await;
    let options = options_on(&page);
    assert_eq!(options["hints"], json!(["hybrid"]));
    assert_eq!(
        options["authenticatorSelection"]["authenticatorAttachment"],
        "cross-platform"
    );
    let mut phone = Device::new();
    let answer = phone.create(&options);
    let page = browser
        .post(
            "/account/passkeys",
            &[
                ("name", "My phone"),
                ("credential", &answer),
                ("csrf_token", &page.csrf_token()),
            ],
        )
        .await;
    assert_eq!(page.location.as_deref(), Some("/account/two-factor"));

    let mut other = Browser::new(&pool).await;
    let page = other.get("/login").await;
    let [any, by_phone] = &all_options_on(&page)[..] else {
        panic!("two passkey buttons: {}", page.body);
    };
    assert!(any["hints"].is_null());
    assert_eq!(by_phone["hints"], json!(["hybrid"]));
    let answer = phone.get(by_phone);
    let page = other
        .post(
            "/login/passkey",
            &[("credential", &answer), ("csrf_token", &page.csrf_token())],
        )
        .await;
    assert_eq!(page.location.as_deref(), Some("/dashboard"));
}

#[sqlx::test]
async fn with_only_a_passkey_the_password_alone_is_not_enough(pool: PgPool) {
    let (_, mut browser) = plain_browser(&pool, "sam").await;
    let mut phone = add_passkey(&mut browser, "Phone").await;
    let mut other = Browser::new(&pool).await;
    let page = other.sign_in_password("sam", GOOD_PASSWORD).await;
    assert_eq!(page.location.as_deref(), Some("/login/code"));
    let page = other.get("/login/code").await;
    assert!(page.body.contains("Use your passkey"));
    assert!(!page.body.contains(r#"name="code""#));
    // Posting a code anyway gets nowhere.
    let page = other
        .post(
            "/login/code",
            &[("code", "123456"), ("csrf_token", &page.csrf_token())],
        )
        .await;
    assert_eq!(page.status, StatusCode::OK);
    assert_eq!(
        other.get("/dashboard").await.location.as_deref(),
        Some("/login")
    );
    other.sign_in_password("sam", GOOD_PASSWORD).await;
    let page = use_passkey(&mut other, "/login/code", &mut phone).await;
    assert_eq!(page.location.as_deref(), Some("/dashboard"));
}

#[sqlx::test]
async fn wrong_passkeys_are_refused(pool: PgPool) {
    let (_, mut browser) = plain_browser(&pool, "sam").await;
    let mut phone = add_passkey(&mut browser, "Phone").await;
    let refused = "That passkey didn&#39;t work";
    let mut other = Browser::new(&pool).await;

    // From another site's page.
    phone.origin = "https://calendar.example.com.evil.example";
    let page = use_passkey(&mut other, "/login", &mut phone).await;
    assert!(page.body.contains(refused), "{}", page.body);
    assert_eq!(last_refusal(&pool).await, "wrong_passkey");
    phone.origin = SITE;

    // The device didn't check who was holding it.
    phone.verifies = false;
    let page = use_passkey(&mut other, "/login", &mut phone).await;
    assert!(page.body.contains(refused));
    phone.verifies = true;

    // Another key claiming to be this one.
    let mut forged = Device::new();
    forged.id = phone.id.clone();
    forged.user = phone.user.clone();
    forged.counter = 100;
    let page = use_passkey(&mut other, "/login", &mut forged).await;
    assert!(page.body.contains(refused));

    // An answer to an earlier challenge.
    let page = other.get("/login").await;
    let old = phone.get(&options_on(&page));
    let page = other.get("/login").await;
    let page = other
        .post(
            "/login/passkey",
            &[("credential", &old), ("csrf_token", &page.csrf_token())],
        )
        .await;
    assert!(page.body.contains(refused));

    // A copy whose counter is behind.
    let page = use_passkey(&mut other, "/login", &mut phone).await;
    assert_eq!(page.location.as_deref(), Some("/dashboard"));
    phone.counter -= 1;
    let mut third = Browser::new(&pool).await;
    let page = use_passkey(&mut third, "/login", &mut phone).await;
    assert!(page.body.contains(refused));
}

#[sqlx::test]
async fn an_answer_works_once(pool: PgPool) {
    let (_, mut browser) = plain_browser(&pool, "sam").await;
    let mut phone = add_passkey(&mut browser, "Phone").await;
    let mut other = Browser::new(&pool).await;
    let page = other.get("/login").await;
    let answer = phone.get(&options_on(&page));
    let fields = [
        ("credential", answer.as_str()),
        ("csrf_token", &page.csrf_token()),
    ];
    let page = other.post("/login/passkey", &fields).await;
    assert_eq!(page.location.as_deref(), Some("/dashboard"));
    let mut thief = Browser::new(&pool).await;
    let token = thief.get("/login").await.csrf_token();
    let page = thief
        .post(
            "/login/passkey",
            &[("credential", &answer), ("csrf_token", &token)],
        )
        .await;
    assert_eq!(page.location, None);
}

#[sqlx::test]
async fn account_rules_and_the_address_limit_also_stop_passkeys(pool: PgPool) {
    let (sam, mut browser) = plain_browser(&pool, "sam").await;
    let mut phone = add_passkey(&mut browser, "Phone").await;
    for (change, undo, reason) in [
        (
            "UPDATE users SET locked_at = now() WHERE pkid = $1",
            "UPDATE users SET locked_at = NULL WHERE pkid = $1",
            "locked_by_admin",
        ),
        (
            "UPDATE users SET ended_at = now() WHERE pkid = $1",
            "UPDATE users SET ended_at = NULL WHERE pkid = $1",
            "not_employed_now",
        ),
    ] {
        for (sql, works) in [(change, false), (undo, true)] {
            let mut tx = audit_tx(&pool).await;
            sqlx::query(sql).bind(sam).execute(&mut *tx).await.unwrap();
            tx.commit().await.unwrap();
            let mut other = Browser::new(&pool).await;
            let page = use_passkey(&mut other, "/login", &mut phone).await;
            assert_eq!(page.location.is_some(), works, "{sql}");
        }
        assert_eq!(last_refusal(&pool).await, reason);
    }

    // A wrong passkey is counted against the address it came from.
    let mut tx = audit_tx(&pool).await;
    sqlx::query!(
        "INSERT INTO audit_events (action, changes, ip_address)
         SELECT 'auth.login_failed', '{}', '198.51.100.7' FROM generate_series(1, $1::bigint)",
        MAX_FAILED_PER_IP
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let mut other = Browser::new(&pool).await;
    let page = other.get("/login").await;
    let body = serde_urlencoded::to_string([
        ("credential", phone.get(&options_on(&page))),
        ("csrf_token", page.csrf_token()),
    ])
    .unwrap();
    let mut request = axum::http::Request::post("/login/passkey")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(axum::body::Body::from(body))
        .unwrap();
    let from: std::net::SocketAddr = "198.51.100.7:4000".parse().unwrap();
    request
        .extensions_mut()
        .insert(axum::extract::ConnectInfo(from));
    let page = other.send(request).await;
    assert_eq!(page.status, StatusCode::TOO_MANY_REQUESTS);
}

#[sqlx::test]
async fn removing_a_passkey_ends_its_sessions_and_only_its_owner_can(pool: PgPool) {
    let (_, mut browser) = plain_browser(&pool, "sam").await;
    let mut phone = add_passkey(&mut browser, "Phone").await;
    let mut there = Browser::new(&pool).await;
    use_passkey(&mut there, "/login", &mut phone).await;
    assert_eq!(there.get("/dashboard").await.status, StatusCode::OK);
    let id = sqlx::query_scalar!(r#"SELECT pkid::text AS "id!" FROM passkeys"#)
        .fetch_one(&pool)
        .await
        .unwrap();

    let (_, mut bob) = plain_browser(&pool, "bob").await;
    let token = bob.get("/account/two-factor").await.csrf_token();
    let fields = |token: &str, password: &str| {
        [
            ("passkey", id.clone()),
            ("current_password", password.to_string()),
            ("csrf_token", token.to_string()),
        ]
    };
    async fn post(browser: &mut Browser, fields: &[(&str, String); 3]) -> Page {
        let fields = fields
            .each_ref()
            .map(|(name, value)| (*name, value.as_str()));
        browser.post("/account/passkeys/remove", &fields).await
    }
    let page = post(&mut bob, &fields(&token, GOOD_PASSWORD)).await;
    assert_eq!(page.status, StatusCode::NOT_FOUND);

    let token = browser.get("/account/two-factor").await.csrf_token();
    let page = post(&mut browser, &fields(&token, "nope nope nope")).await;
    assert!(page.body.contains("Your current password is wrong."));
    let page = post(&mut browser, &fields(&token, GOOD_PASSWORD)).await;
    assert_eq!(page.location.as_deref(), Some("/account/two-factor"));
    assert_eq!(browser.get("/dashboard").await.status, StatusCode::OK);
    assert_eq!(
        there.get("/dashboard").await.location.as_deref(),
        Some("/login")
    );
    let page = use_passkey(&mut there, "/login", &mut phone).await;
    assert!(page.location.is_none());
}

#[sqlx::test]
async fn a_reset_removes_passkeys_too(pool: PgPool) {
    let (_, mut browser) = plain_browser(&pool, "sam").await;
    add_passkey(&mut browser, "Phone").await;
    reset_two_factor(&pool, "sam").await.unwrap();
    let mut other = Browser::new(&pool).await;
    let page = other.sign_in_password("sam", GOOD_PASSWORD).await;
    assert_eq!(page.location.as_deref(), Some("/dashboard"));
}

#[sqlx::test]
async fn without_a_public_url_no_passkeys_are_offered(pool: PgPool) {
    let config = Config {
        passkeys: None,
        ..config()
    };
    let mut browser = Browser::with(build_router(pool.clone(), config).await.unwrap());
    let mut tx = audit_tx(&pool).await;
    add_user(&mut tx, "sam").await;
    tx.commit().await.unwrap();
    assert!(!browser.get("/login").await.body.contains("passkey"));
    browser.sign_in("sam", GOOD_PASSWORD).await;
    let page = browser.get("/account/two-factor").await;
    assert!(!page.body.contains("Passkeys"));
}
