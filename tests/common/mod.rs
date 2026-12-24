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
    client::TrustedProxies,
    passkeys,
    planning::publications,
    two_factor::{self, Key},
    Config,
};
use password_auth::generate_hash;
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use tower::ServiceExt;
use uuid::Uuid;

pub const GOOD_PASSWORD: &str = "violet tractor sings at noon";

/// The address the tests' browsers think they are at.
pub const SITE: &str = "https://calendar.example.com";

/// Every test admin's authenticator app holds this secret.
pub const TOTP_SECRET: &[u8] = b"12345678901234567890";

pub fn two_factor_key() -> Key {
    Key::from_base64("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=").unwrap()
}

pub fn config() -> Config {
    Config {
        tls: false,
        google: None,
        two_factor_key: two_factor_key(),
        passkeys: Some(passkeys::Site::new(SITE).unwrap()),
        trusted_proxies: TrustedProxies::default(),
    }
}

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

/// Turns two-factor on for `user_id`, with [`TOTP_SECRET`] in their app and no code used yet.
pub async fn turn_on_two_factor(conn: &mut PgConnection, user_id: Uuid) {
    sqlx::query!(
        "UPDATE users SET totp_secret_enc = $2, totp_confirmed_at = now(), totp_last_step = 0
          WHERE pkid = $1",
        user_id,
        two_factor_key().seal(user_id, TOTP_SECRET).unwrap()
    )
    .execute(conn)
    .await
    .unwrap();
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
        Self::with(build_router(pool.clone(), config()).await.unwrap())
    }

    pub fn with(app: Router) -> Self {
        Self { app, cookie: None }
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

    /// Signs in with the password, then with a code when it is asked for.
    pub async fn sign_in(&mut self, login_name: &str, password: &str) -> Page {
        let page = self.sign_in_password(login_name, password).await;
        if page.location.as_deref() == Some("/login/code") {
            let code = two_factor::code_at(TOTP_SECRET, two_factor::step_now());
            return self.type_code(&code).await;
        }
        page
    }

    pub async fn type_code(&mut self, code: &str) -> Page {
        let token = self.get("/login/code").await.csrf_token();
        self.post("/login/code", &[("code", code), ("csrf_token", &token)])
            .await
    }

    pub async fn sign_in_password(&mut self, login_name: &str, password: &str) -> Page {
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
    turn_on_two_factor(&mut tx, user).await;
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

// ===== Calendars and videos (stage 4) =====

pub async fn add_calendar(conn: &mut PgConnection, name: &str) -> Uuid {
    sqlx::query_scalar!(
        "INSERT INTO calendars (name) VALUES ($1) RETURNING pkid",
        name
    )
    .fetch_one(conn)
    .await
    .unwrap()
}

/// A primary channel (`follows` None) or a follower of `follows` after `delay`, with an upload lead of `lead` (Postgres interval text, such as '2 days').
pub async fn add_channel(
    conn: &mut PgConnection,
    calendar_id: Uuid,
    name: &str,
    lead: &str,
    follows: Option<(Uuid, &str)>,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar!(
        "INSERT INTO channels (calendar_id, name, platform_id, upload_lead,
                               follows_channel_id, follow_delay)
         VALUES ($1, $2, (SELECT pkid FROM platforms WHERE code = 'youtube'), $3::text::interval,
                 $4, $5::text::interval)
         RETURNING pkid",
        calendar_id,
        name,
        lead,
        follows.map(|(id, _)| id),
        follows.map(|(_, delay)| delay),
    )
    .fetch_one(conn)
    .await
}

/// A series on `channel_id`, on that channel's calendar, on the clock of `zone`, starting at the
/// start of 2026.
pub async fn add_series(
    conn: &mut PgConnection,
    channel_id: Uuid,
    title: &str,
    zone: &str,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar!(
        "INSERT INTO series (calendar_id, primary_channel_id, title, time_zone_id, starts_at)
         SELECT ch.calendar_id, ch.pkid, $2, tz.pkid, '2026-01-01 00:00Z'
           FROM channels ch, time_zones tz
          WHERE ch.pkid = $1 AND tz.code = $3
         RETURNING pkid",
        channel_id,
        title,
        zone
    )
    .fetch_one(conn)
    .await
}

/// A video in `series_id` on the default video workflow's first stage, released at the clock
/// time `release_local` ('2026-03-07 10:00') on the series' clock, with a Draft
/// publication on each live channel of its group, as the Videos screen adds it.
pub async fn add_video(
    conn: &mut PgConnection,
    series_id: Uuid,
    title: &str,
    release_local: &str,
) -> Uuid {
    let video = sqlx::query_scalar!(
        "INSERT INTO videos (calendar_id, series_id, primary_channel_id, working_title, format_id,
                             workflow_id, state_id, release_local)
         SELECT s.calendar_id, s.pkid, s.primary_channel_id, $2,
                (SELECT pkid FROM video_formats WHERE code = 'long_form'), w.pkid, u.state_id,
                $3::text::timestamp
           FROM series s, workflows w
           JOIN workflow_state_usage u ON u.workflow_id = w.pkid AND u.is_initial
          WHERE s.pkid = $1 AND w.kind = 'video' AND w.is_default
         RETURNING pkid",
        series_id,
        title,
        release_local
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    publications::add_drafts(conn, &[video]).await.unwrap();
    video
}

/// The live publication of `video` on `channel`.
pub async fn publication(conn: &mut PgConnection, video: Uuid, channel: Uuid) -> Uuid {
    sqlx::query_scalar!(
        "SELECT pkid FROM publications WHERE video_id = $1 AND channel_id = $2 AND archived_at IS NULL",
        video,
        channel
    )
    .fetch_one(conn)
    .await
    .unwrap()
}

/// Moves a live row of `table` (videos, segments, assets, publications) to the state with
/// `code`, as a step would.
pub async fn move_to(
    conn: &mut PgConnection,
    table: &str,
    id: Uuid,
    code: &str,
) -> Result<(), sqlx::Error> {
    let sql = format!(
        "UPDATE {table} SET state_id = (SELECT pkid FROM workflow_states WHERE code = $2) WHERE pkid = $1"
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .bind(code)
        .execute(conn)
        .await
        .map(|_| ())
}

/// A clearance need on `video`, of kind `kind` ('location' or 'content').
pub async fn add_clearance_need(
    conn: &mut PgConnection,
    video: Uuid,
    name: &str,
    kind: &str,
) -> Uuid {
    // A location release is for a location: one of its own, named after it.
    let location = if kind == "location" {
        Some(
            sqlx::query_scalar!(
                "INSERT INTO locations (name) VALUES ($1 || ' ' || gen_random_uuid()) RETURNING pkid",
                name
            )
            .fetch_one(&mut *conn)
            .await
            .unwrap(),
        )
    } else {
        None
    };
    sqlx::query_scalar!(
        "INSERT INTO clearance_needs (calendar_id, video_id, kind_id, name, location_id,
                                      needs_location)
         SELECT v.calendar_id, v.pkid, k.pkid, $2, $4, k.needs_location
           FROM videos v, clearance_kinds k WHERE v.pkid = $1 AND k.code = $3
         RETURNING pkid",
        video,
        name,
        kind,
        location
    )
    .fetch_one(conn)
    .await
    .unwrap()
}

/// The signed clearance for `need`, signed a day ago, expiring at `expires_at` (None: never).
pub async fn file_clearance(
    conn: &mut PgConnection,
    need: Uuid,
    expires_at: Option<DateTime<Utc>>,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar!(
        "INSERT INTO clearances (calendar_id, need_id, holder, covers, file_url, signed_at, expires_at)
         SELECT n.calendar_id, n.pkid, 'Owner', 'Use in this video, worldwide, forever.',
                'https://files.example/signed.pdf', now() - interval '1 day', $2
           FROM clearance_needs n WHERE n.pkid = $1
         RETURNING pkid",
        need,
        expires_at
    )
    .fetch_one(conn)
    .await
}

/// An asset in `calendar`'s library, of kind `kind`, at the default asset workflow's start.
pub async fn add_asset(conn: &mut PgConnection, calendar: Uuid, name: &str, kind: &str) -> Uuid {
    sqlx::query_scalar!(
        "INSERT INTO assets (calendar_id, kind_id, name, workflow_id, state_id)
         SELECT $1, (SELECT pkid FROM asset_kinds WHERE code = $3), $2, w.pkid, u.state_id
           FROM workflows w JOIN workflow_state_usage u ON u.workflow_id = w.pkid AND u.is_initial
          WHERE w.kind = 'asset' AND w.is_default
         RETURNING pkid",
        calendar,
        name,
        kind
    )
    .fetch_one(conn)
    .await
    .unwrap()
}

/// A role with `screens` (all four permissions each), granted to a new group holding `user_id`
/// on `calendar_id` from yesterday on.
pub async fn grant_on_calendar(
    conn: &mut PgConnection,
    user_id: Uuid,
    calendar_id: Uuid,
    screens: &[&str],
    can_change: bool,
) {
    let group = sqlx::query_scalar!(
        "INSERT INTO groups (name) VALUES ('Group ' || gen_random_uuid()) RETURNING pkid"
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    let role = sqlx::query_scalar!(
        "INSERT INTO roles (name) VALUES ('Role ' || gen_random_uuid()) RETURNING pkid"
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    let screens: Vec<String> = screens.iter().map(|s| s.to_string()).collect();
    sqlx::query!(
        "INSERT INTO role_permissions (role_id, screen_id, can_insert, can_modify, can_delete)
         SELECT $1, pkid, $3, $3, $3 FROM screens WHERE code = ANY($2)",
        role,
        &screens,
        can_change
    )
    .execute(&mut *conn)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO group_members (group_id, user_id, starts_at, employment)
         SELECT $1, pkid, started_at, employment FROM users WHERE pkid = $2",
        group,
        user_id
    )
    .execute(&mut *conn)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO calendar_grants (calendar_id, group_id, role_id, starts_at)
         VALUES ($1, $2, $3, now() - interval '1 day')",
        calendar_id,
        group,
        role
    )
    .execute(&mut *conn)
    .await
    .unwrap();
}

/// A role with `screens` (all four permissions each), granted company-wide to a new group
/// holding `user_id`.
pub async fn grant_company_wide(conn: &mut PgConnection, user_id: Uuid, screens: &[&str]) {
    let group = sqlx::query_scalar!(
        "INSERT INTO groups (name) VALUES ('Group ' || gen_random_uuid()) RETURNING pkid"
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    let role = sqlx::query_scalar!(
        "INSERT INTO roles (name) VALUES ('Role ' || gen_random_uuid()) RETURNING pkid"
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    let screens: Vec<String> = screens.iter().map(|s| s.to_string()).collect();
    sqlx::query!(
        "INSERT INTO role_permissions (role_id, screen_id, can_insert, can_modify, can_delete)
         SELECT $1, pkid, TRUE, TRUE, TRUE FROM screens WHERE code = ANY($2)",
        role,
        &screens
    )
    .execute(&mut *conn)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO group_members (group_id, user_id, starts_at, employment)
         SELECT $1, pkid, started_at, employment FROM users WHERE pkid = $2",
        group,
        user_id
    )
    .execute(&mut *conn)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO company_grants (group_id, role_id, starts_at)
         VALUES ($1, $2, now() - interval '1 day')",
        group,
        role
    )
    .execute(&mut *conn)
    .await
    .unwrap();
}

// ===== Shoots (stage 6) =====

/// An appointment on `video` from `starts` to `ends` (UTC text, such as '2027-03-15 14:00Z'),
/// that must end `needed_before` before the video's finish.
pub async fn add_appointment(
    conn: &mut PgConnection,
    video: Uuid,
    name: &str,
    starts: &str,
    ends: &str,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar!(
        "INSERT INTO appointments (calendar_id, video_id, name, starts_at, ends_at)
         SELECT v.calendar_id, v.pkid, $2, $3::text::timestamptz, $4::text::timestamptz
           FROM videos v WHERE v.pkid = $1
         RETURNING pkid",
        video,
        name,
        starts,
        ends
    )
    .fetch_one(conn)
    .await
}

/// Books `user` on `appointment`, as the People booked screen does.
pub async fn book_person(
    conn: &mut PgConnection,
    appointment: Uuid,
    user: Uuid,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar!(
        "INSERT INTO appointment_people (calendar_id, appointment_id, user_id, period,
                                         appointment_live, employment)
         SELECT a.calendar_id, a.pkid, u.pkid, a.period, a.is_live, u.employment
           FROM appointments a, users u WHERE a.pkid = $1 AND u.pkid = $2
         RETURNING pkid",
        appointment,
        user
    )
    .fetch_one(conn)
    .await
}

pub async fn add_room(conn: &mut PgConnection, name: &str) -> Uuid {
    sqlx::query_scalar!(
        "INSERT INTO resources (name) VALUES ($1) RETURNING pkid",
        name
    )
    .fetch_one(conn)
    .await
    .unwrap()
}

pub async fn book_room(
    conn: &mut PgConnection,
    appointment: Uuid,
    room: Uuid,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar!(
        "INSERT INTO appointment_resources (calendar_id, appointment_id, resource_id, period,
                                            appointment_live)
         SELECT a.calendar_id, a.pkid, $2, a.period, a.is_live FROM appointments a WHERE a.pkid = $1
         RETURNING pkid",
        appointment,
        room
    )
    .fetch_one(conn)
    .await
}

/// A crew holding `members` from their start of employment on; the first is its lead.
pub async fn add_crew(conn: &mut PgConnection, name: &str, members: &[Uuid]) -> Uuid {
    let crew = sqlx::query_scalar!("INSERT INTO crews (name) VALUES ($1) RETURNING pkid", name)
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    for (i, member) in members.iter().enumerate() {
        sqlx::query!(
            "INSERT INTO crew_members (crew_id, user_id, starts_at, is_lead, employment)
             SELECT $1, pkid, started_at, $3, employment FROM users WHERE pkid = $2",
            crew,
            member,
            i == 0
        )
        .execute(&mut *conn)
        .await
        .unwrap();
    }
    crew
}

/// A shoot need of type `subtype` on `appointment`, due `offset` after it starts, on the
/// workflow named `workflow` (None: the first one tagged for the type).
pub async fn add_shoot_need(
    conn: &mut PgConnection,
    appointment: Uuid,
    name: &str,
    subtype: &str,
    offset: &str,
    workflow: Option<&str>,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar!(
        "INSERT INTO shoot_needs (workflow_id, state_id, workflow_subtype, calendar_id,
                                  appointment_id, period, appointment_live, name, needed_offset)
         SELECT w.pkid, u.state_id, $3, a.calendar_id, a.pkid, a.period, a.is_live, $2,
                $4::text::interval
           FROM appointments a, workflows w
           JOIN workflow_state_usage u ON u.workflow_id = w.pkid AND u.is_initial
          WHERE a.pkid = $1 AND w.kind = 'shoot_need'
            AND w.name = coalesce($5, (SELECT w2.name FROM workflow_subtype_usage t
                                          JOIN workflows w2 ON w2.pkid = t.workflow_id
                                         WHERE t.subtype = $3 LIMIT 1))
         RETURNING pkid",
        appointment,
        name,
        subtype,
        offset,
        workflow
    )
    .fetch_one(conn)
    .await
}

pub async fn add_talent(conn: &mut PgConnection, name: &str) -> Uuid {
    sqlx::query_scalar!(
        "INSERT INTO talent (name, contact) VALUES ($1, 'Phone: 555-0100') RETURNING pkid",
        name
    )
    .fetch_one(conn)
    .await
    .unwrap()
}

pub async fn book_talent(conn: &mut PgConnection, appointment: Uuid, talent: Uuid) -> Uuid {
    sqlx::query_scalar!(
        "INSERT INTO appointment_talent (calendar_id, appointment_id, talent_id, part)
         SELECT a.calendar_id, a.pkid, $2, 'Guest' FROM appointments a WHERE a.pkid = $1
         RETURNING pkid",
        appointment,
        talent
    )
    .fetch_one(conn)
    .await
    .unwrap()
}

/// A signed release for the person booked in `booking`, signed a day ago, expiring at
/// `expires_at`.
pub async fn file_talent_release(
    conn: &mut PgConnection,
    booking: Uuid,
    expires_at: Option<DateTime<Utc>>,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar!(
        "INSERT INTO talent_releases (talent_id, covers, file_url, signed_at, expires_at)
         SELECT b.talent_id, 'All media, worldwide, forever.',
                'https://files.example/release.pdf', now() - interval '1 day', $2
           FROM appointment_talent b WHERE b.pkid = $1
         RETURNING pkid",
        booking,
        expires_at
    )
    .fetch_one(conn)
    .await
}

// ===== Gear (stage 7) =====

/// A model of the kind with `kind_code` ('crate', 'case', 'gear', 'accessory', 'consumable').
pub async fn add_model(conn: &mut PgConnection, name: &str, kind_code: &str) -> Uuid {
    sqlx::query_scalar!(
        "INSERT INTO equipment_models (name, kind_id, nest_rank, is_tagged)
         SELECT $1, pkid, nest_rank, is_tagged FROM equipment_kinds WHERE code = $2
         RETURNING pkid",
        name,
        kind_code
    )
    .fetch_one(conn)
    .await
    .unwrap()
}

/// A piece of `model`, Ready on the default gear workflow.
pub async fn add_item(conn: &mut PgConnection, model: Uuid) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar!(
        "INSERT INTO equipment_items (workflow_id, state_id, model_id, nest_rank, is_tagged)
         SELECT w.pkid, u.state_id, m.pkid, m.nest_rank, m.is_tagged
           FROM equipment_models m, workflows w
           JOIN workflow_state_usage u ON u.workflow_id = w.pkid AND u.is_initial
          WHERE m.pkid = $1 AND w.kind = 'equipment' AND w.is_default
         RETURNING pkid",
        model
    )
    .fetch_one(conn)
    .await
}

pub async fn asset_tag(conn: &mut PgConnection, item: Uuid) -> i64 {
    sqlx::query_scalar!(
        "SELECT asset_tag FROM equipment_items WHERE pkid = $1",
        item
    )
    .fetch_one(conn)
    .await
    .unwrap()
}

/// Puts `item` inside (or onto) `container` from now on.
pub async fn put_inside(
    conn: &mut PgConnection,
    item: Uuid,
    container: Uuid,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar!(
        "INSERT INTO equipment_contents (item_id, item_rank, container_id, container_rank)
         SELECT i.pkid, i.nest_rank, c.pkid, c.nest_rank
           FROM equipment_items i, equipment_items c WHERE i.pkid = $1 AND c.pkid = $2
         RETURNING pkid",
        item,
        container
    )
    .fetch_one(conn)
    .await
}

/// Steps `item` to the state with `code` (the workflow trigger checks the step).
pub async fn set_gear_state(
    conn: &mut PgConnection,
    item: Uuid,
    code: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE equipment_items SET state_id = (SELECT pkid FROM workflow_states WHERE code = $2)
          WHERE pkid = $1",
        item,
        code
    )
    .execute(conn)
    .await
    .map(|_| ())
}

pub async fn gear_state(conn: &mut PgConnection, item: Uuid) -> String {
    sqlx::query_scalar!(
        "SELECT ws.code FROM equipment_items i JOIN workflow_states ws ON ws.pkid = i.state_id
          WHERE i.pkid = $1",
        item
    )
    .fetch_one(conn)
    .await
    .unwrap()
}

pub async fn add_package(
    conn: &mut PgConnection,
    appointment: Uuid,
    name: &str,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar!(
        "INSERT INTO packages (calendar_id, appointment_id, name, period, appointment_live)
         SELECT a.calendar_id, a.pkid, $2, a.period, a.is_live FROM appointments a WHERE a.pkid = $1
         RETURNING pkid",
        appointment,
        name
    )
    .fetch_one(conn)
    .await
}

/// Adds `item` (just that piece) to `package`.
pub async fn pack(conn: &mut PgConnection, package: Uuid, item: Uuid) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar!(
        "INSERT INTO package_items (calendar_id, package_id, item_id, period, package_live)
         SELECT p.calendar_id, p.pkid, $2, p.period, p.is_live FROM packages p WHERE p.pkid = $1
         RETURNING pkid",
        package,
        item
    )
    .fetch_one(conn)
    .await
}

// ===== Templates (stage 8) =====

/// A video template on `calendar` with the long-form format and the default video workflow.
pub async fn add_video_template(conn: &mut PgConnection, calendar: Uuid, name: &str) -> Uuid {
    sqlx::query_scalar!(
        "INSERT INTO video_templates (calendar_id, name, format_id, workflow_id, brief)
         SELECT $1, $2, (SELECT pkid FROM video_formats WHERE code = 'long_form'), w.pkid,
                'The usual brief'
           FROM workflows w WHERE w.kind = 'video' AND w.is_default
         RETURNING pkid",
        calendar,
        name
    )
    .fetch_one(conn)
    .await
    .unwrap()
}

/// A library segment on `calendar` titled `title`, of kind `kind` ('intro', 'main').
pub async fn add_segment_template(
    conn: &mut PgConnection,
    calendar: Uuid,
    name: &str,
    title: &str,
    kind: &str,
) -> Uuid {
    sqlx::query_scalar!(
        "INSERT INTO segment_templates (calendar_id, name, kind_id, title, planned_seconds)
         VALUES ($1, $2, (SELECT pkid FROM segment_kinds WHERE code = $4), $3, 30)
         RETURNING pkid",
        calendar,
        name,
        title,
        kind
    )
    .fetch_one(conn)
    .await
    .unwrap()
}

/// Posts a form with a file, the way a browser sends one: `fields` in order (the CSRF token
/// first), then the file part named `file`.
pub async fn post_with_file(
    browser: &mut Browser,
    uri: &str,
    fields: &[(&str, &str)],
    file_name: &str,
    bytes: &[u8],
) -> Page {
    const BOUNDARY: &str = "----mcm-test-boundary";
    let mut body = Vec::new();
    for (name, value) in fields {
        body.extend_from_slice(
            format!(
                "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    body.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{file_name}\"\r\n\
             Content-Type: application/octet-stream\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    browser
        .send(
            Request::builder()
                .method("POST")
                .uri(uri)
                .header(
                    header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={BOUNDARY}"),
                )
                .body(Body::from(body))
                .unwrap(),
        )
        .await
}
