//! Google Calendar sync (docs/google-calendar.md), against a stand-in for Google's API that
//! keeps events, versions (etags) and sync tokens the way Google does.

mod common;

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, patch, post},
    Form, Json, Router,
};
use base64::Engine;
use common::*;
use media_calendar_manager::{
    build_router,
    google::{sync, Client, Google},
    Config,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

const KEY: &str = include_str!("google_test_key.json");

// ===== The stand-in =====

#[derive(Default)]
struct Store {
    /// (calendar address, event id) → the event, with the change number it was last touched at.
    events: BTreeMap<(String, String), (u64, Value)>,
    changes: u64,
    /// Sync tokens from before this change are refused with 410.
    forgotten: u64,
    /// Calendars nobody shared.
    unshared: Vec<String>,
    writes: usize,
    sign_ins: usize,
}

type Shared = Arc<Mutex<Store>>;

fn refuse(status: u16, reason: &str) -> Response {
    let body = json!({ "error": { "message": reason, "errors": [{ "reason": reason }] } });
    (StatusCode::from_u16(status).unwrap(), Json(body)).into_response()
}

impl Store {
    fn save(&mut self, address: &str, mut event: Value) -> Value {
        self.changes += 1;
        event["etag"] = json!(format!("\"{}\"", self.changes));
        let id = event["id"].as_str().unwrap().to_string();
        self.events
            .insert((address.to_string(), id), (self.changes, event.clone()));
        event
    }

    fn change(&mut self, address: &str, id: &str, changes: &Value) -> Value {
        let mut event = self.events[&(address.to_string(), id.to_string())]
            .1
            .clone();
        merge(&mut event, changes);
        self.save(address, event)
    }
}

/// JSON merge patch, as Google's PATCH works.
fn merge(into: &mut Value, changes: &Value) {
    for (key, value) in changes.as_object().unwrap() {
        if value.is_null() {
            into.as_object_mut().unwrap().remove(key);
        } else if value.is_object() && into[key].is_object() {
            merge(&mut into[key], value);
        } else {
            into[key] = value.clone();
        }
    }
}

async fn sign_in(
    State(store): State<Shared>,
    Form(form): Form<BTreeMap<String, String>>,
) -> Response {
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let (signed, signature) = form["assertion"].rsplit_once('.').unwrap();
    let key: Value = serde_json::from_str(KEY).unwrap();
    let pem: String = key["private_key"]
        .as_str()
        .unwrap()
        .lines()
        .filter(|l| !l.starts_with('-'))
        .collect();
    let der = base64::engine::general_purpose::STANDARD
        .decode(pem)
        .unwrap();
    let pair = ring::signature::RsaKeyPair::from_pkcs8(&der).unwrap();
    ring::signature::UnparsedPublicKey::new(
        &ring::signature::RSA_PKCS1_2048_8192_SHA256,
        pair.public().as_ref(),
    )
    .verify(signed.as_bytes(), &b64.decode(signature).unwrap())
    .expect("the assertion is signed with the account's key");
    let claims: Value =
        serde_json::from_slice(&b64.decode(signed.split_once('.').unwrap().1).unwrap()).unwrap();
    assert_eq!(claims["iss"], "calendar@test.example");
    assert_eq!(claims["aud"], "https://oauth2.googleapis.com/token");
    store.lock().unwrap().sign_ins += 1;
    Json(json!({ "access_token": "let-me-in", "expires_in": 3599 })).into_response()
}

async fn list(
    State(store): State<Shared>,
    Path(address): Path<String>,
    Query(query): Query<BTreeMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    assert_eq!(headers["authorization"], "Bearer let-me-in");
    let store = store.lock().unwrap();
    if store.unshared.contains(&address) {
        return refuse(404, "notFound");
    }
    let since: u64 = match query.get("syncToken") {
        Some(token) => {
            assert!(!query.contains_key("timeMin"), "Google refuses both");
            token.parse().unwrap()
        }
        None => 0,
    };
    if query.contains_key("syncToken") && since < store.forgotten {
        return refuse(410, "fullSyncRequired");
    }
    // Two to a page, so paging is used.
    let from: usize = query.get("pageToken").map_or(0, |p| p.parse().unwrap());
    let all: Vec<&Value> = store
        .events
        .iter()
        .filter(|((a, _), (at, _))| *a == address && *at > since)
        .map(|(_, (_, event))| event)
        .collect();
    let mut page = json!({
        "items": all.iter().skip(from).take(2).collect::<Vec<_>>(),
        "timeZone": "America/Toronto",
    });
    if all.len() > from + 2 {
        page["nextPageToken"] = json!((from + 2).to_string());
    } else {
        page["nextSyncToken"] = json!(store.changes.to_string());
    }
    Json(page).into_response()
}

async fn insert(
    State(store): State<Shared>,
    Path(address): Path<String>,
    Json(event): Json<Value>,
) -> Response {
    let mut store = store.lock().unwrap();
    if store.unshared.contains(&address) {
        return refuse(404, "notFound");
    }
    let id = event["id"].as_str().unwrap().to_string();
    assert!(
        id.len() >= 5 && id.chars().all(|c| matches!(c, '0'..='9' | 'a'..='v')),
        "Google refuses the id {id}"
    );
    store.writes += 1;
    if store.events.contains_key(&(address.clone(), id)) {
        return refuse(409, "duplicate");
    }
    Json(store.save(&address, event)).into_response()
}

async fn read(State(store): State<Shared>, Path(key): Path<(String, String)>) -> Response {
    match store.lock().unwrap().events.get(&key) {
        Some((_, event)) => Json(event.clone()).into_response(),
        None => refuse(404, "notFound"),
    }
}

async fn change(
    State(store): State<Shared>,
    Path(key): Path<(String, String)>,
    headers: HeaderMap,
    Json(changes): Json<Value>,
) -> Response {
    let mut store = store.lock().unwrap();
    store.writes += 1;
    let Some((_, event)) = store.events.get(&key) else {
        return refuse(404, "notFound");
    };
    if headers.get("if-match").map(|v| v.to_str().unwrap()) != event["etag"].as_str() {
        return refuse(412, "conditionNotMet");
    }
    Json(store.change(&key.0, &key.1, &changes)).into_response()
}

async fn remove(State(store): State<Shared>, Path(key): Path<(String, String)>) -> Response {
    let mut store = store.lock().unwrap();
    store.writes += 1;
    match store.events.get(&key) {
        Some((_, event)) if event["status"] == "cancelled" => refuse(410, "deleted"),
        None => refuse(404, "notFound"),
        Some(_) => {
            store.change(&key.0, &key.1, &json!({ "status": "cancelled" }));
            StatusCode::NO_CONTENT.into_response()
        }
    }
}

// ===== A calendar with a shoot, going to Google =====

struct Setup {
    pool: PgPool,
    google: Arc<Google>,
    store: Shared,
    calendar: Uuid,
    video: Uuid,
    shoot: Uuid,
}

const SHOOTS: &str = "shoots@group.calendar.google.com";

/// A time `days` ahead at `hour`:00 UTC, as the API writes it.
fn time(days: i64, hour: u32) -> String {
    let day = (chrono::Utc::now() + chrono::Duration::days(days)).date_naive();
    format!("{day}T{hour:02}:00:00Z")
}

async fn setup(pool: PgPool) -> Setup {
    let store = Shared::default();
    let app = Router::new()
        .route("/token", post(sign_in))
        .route("/calendars/{address}/events", get(list).post(insert))
        .route(
            "/calendars/{address}/events/{id}",
            patch(change).get(read).delete(remove),
        )
        .with_state(store.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let google = Google::new(Client::new(KEY, &base, &format!("{base}token")).unwrap());

    let mut tx = audit_tx(&pool).await;
    let calendar = add_calendar(&mut tx, "Main brand").await;
    let channel = add_channel(&mut tx, calendar, "Main", "2 days", None)
        .await
        .unwrap();
    let series = add_series(&mut tx, channel, "Sunday service", "America/Toronto")
        .await
        .unwrap();
    let release = time(40, 15).replace('T', " ").replace('Z', "");
    let video = add_video(&mut tx, series, "Hope", &release).await;
    let shoot = add_appointment(&mut tx, video, "Interview", &time(10, 14), &time(10, 16))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    Setup {
        pool,
        google,
        store,
        calendar,
        video,
        shoot,
    }
}

impl Setup {
    /// A Google calendar at `address` that gets `groups` of the setup's calendar.
    async fn send_to(&self, address: &str, takes_changes: bool, groups: &[&str]) -> Uuid {
        let mut tx = audit_tx(&self.pool).await;
        let id = sqlx::query_scalar!(
            "INSERT INTO google_calendars (name, address, takes_changes) VALUES ($1, $1, $2)
             RETURNING pkid",
            address,
            takes_changes
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let groups: Vec<String> = groups.iter().map(|g| g.to_string()).collect();
        sqlx::query!(
            "INSERT INTO google_routes (calendar_id, group_id, google_calendar_id)
             SELECT $1, pkid, $2 FROM google_entry_groups WHERE code = ANY($3)",
            self.calendar,
            id,
            &groups
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        id
    }

    async fn push(&self) {
        assert!(sync::push(&self.pool, &self.google).await.unwrap());
    }

    async fn pull(&self, id: Uuid) -> sync::Report {
        let report = sync::pull(&self.pool, &self.google, &[id]).await.unwrap();
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        report
    }

    /// Runs one statement on the shoot, as a person's edit would.
    async fn edit(&self, set: &str) {
        let mut tx = audit_tx(&self.pool).await;
        let sql = format!("UPDATE appointments SET {set} WHERE pkid = $1");
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(self.shoot)
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    /// The events on `address` that aren't deleted.
    fn on(&self, address: &str) -> Vec<Value> {
        let store = self.store.lock().unwrap();
        store
            .events
            .iter()
            .filter(|((a, _), (_, e))| a == address && e["status"] != "cancelled")
            .map(|(_, (_, event))| event.clone())
            .collect()
    }

    fn titles(&self, address: &str) -> Vec<String> {
        let mut titles: Vec<String> = self
            .on(address)
            .iter()
            .map(|e| e["summary"].as_str().unwrap().to_string())
            .collect();
        titles.sort();
        titles
    }

    /// Someone edits the event titled `title` in Google.
    fn in_google(&self, address: &str, title: &str, changes: Value) {
        let event = self
            .on(address)
            .into_iter()
            .find(|e| e["summary"] == title)
            .unwrap_or_else(|| panic!("no event titled {title}"));
        let mut store = self.store.lock().unwrap();
        store.change(address, event["id"].as_str().unwrap(), &changes);
    }

    fn writes(&self) -> usize {
        self.store.lock().unwrap().writes
    }

    async fn starts_at(&self) -> String {
        sqlx::query_scalar!(
            "SELECT starts_at FROM appointments WHERE pkid = $1",
            self.shoot
        )
        .fetch_one(&self.pool)
        .await
        .unwrap()
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    }

    async fn open_question(&self) -> Option<(Uuid, String, String)> {
        sqlx::query!(
            "SELECT pkid, question, reason FROM google_questions WHERE answered_at IS NULL"
        )
        .fetch_optional(&self.pool)
        .await
        .unwrap()
        .map(|q| (q.pkid, q.question, q.reason))
    }

    /// A signed-in person with `screens` on the setup's calendar, on an app that has Google.
    async fn person(&self, name: &str, screens: &[&str]) -> Browser {
        let mut tx = audit_tx(&self.pool).await;
        let user = add_user(&mut tx, name).await;
        grant_on_calendar(&mut tx, user, self.calendar, screens, true).await;
        tx.commit().await.unwrap();
        let app = build_router(
            self.pool.clone(),
            Config {
                google: Some(self.google.clone()),
                ..config()
            },
        )
        .await
        .unwrap();
        let mut browser = Browser::with(app);
        browser.sign_in(name, GOOD_PASSWORD).await;
        browser
    }
}

const ALL: [&str; 4] = ["shoots", "releases", "deadlines", "stages"];

// ===== To Google =====

#[sqlx::test]
async fn changes_here_reach_google_once(pool: PgPool) {
    let s = setup(pool).await;
    s.push().await;
    assert_eq!(
        s.writes(),
        0,
        "nothing goes anywhere until an admin says so"
    );

    s.send_to(SHOOTS, true, &["shoots"]).await;
    s.push().await;
    let events = s.on(SHOOTS);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["summary"], "Interview (Hope)");
    assert_eq!(events[0]["start"]["dateTime"], time(10, 14).as_str());
    assert!(events[0]["description"]
        .as_str()
        .unwrap()
        .contains("Video: Hope\nSeries: Sunday service"));

    s.push().await;
    assert_eq!(s.writes(), 1, "nothing changed, so nothing is sent");
    s.edit("starts_at = starts_at + interval '1 hour', location = 'Studio B'")
        .await;
    s.push().await;
    let events = s.on(SHOOTS);
    assert_eq!(events[0]["start"]["dateTime"], time(10, 15).as_str());
    assert_eq!(events[0]["location"], "Studio B");
    assert_eq!(s.writes(), 2);

    s.edit("archived_at = now()").await;
    s.push().await;
    assert!(s.on(SHOOTS).is_empty());
    assert_eq!(
        s.store.lock().unwrap().sign_ins,
        1,
        "one sign-in lasts an hour"
    );
}

#[sqlx::test]
async fn everything_can_share_one_google_calendar(pool: PgPool) {
    let s = setup(pool).await;
    let id = s.send_to(SHOOTS, true, &ALL).await;
    s.push().await;
    let titles = s.titles(SHOOTS);
    for title in [
        "Interview (Hope)",
        "Goes live: Hope on Main",
        "Upload by: Hope to Main",
        "Finish: Hope",
    ] {
        assert!(titles.contains(&title.to_string()), "{title} in {titles:?}");
    }
    let sent = s.writes();
    assert_eq!(sent, titles.len(), "each entry once");

    // The first read sees every one of them come back, and does nothing.
    let report = s.pull(id).await;
    assert_eq!((report.changed, report.waiting), (0, 0));
    assert_eq!(s.writes(), sent);

    // A release dragged in Google goes back; the shoot beside it on the same calendar moves.
    let move_to = |hour| json!({ "start": { "dateTime": time(11, hour) }, "end": { "dateTime": time(11, hour + 1) } });
    s.in_google(SHOOTS, "Goes live: Hope on Main", move_to(9));
    s.in_google(SHOOTS, "Interview (Hope)", move_to(18));
    assert_eq!(s.pull(id).await.changed, 1);
    assert_eq!(s.starts_at().await, time(11, 18));
    assert_eq!(s.titles(SHOOTS), titles);
    let release = s
        .on(SHOOTS)
        .into_iter()
        .find(|e| e["summary"] == "Goes live: Hope on Main")
        .unwrap();
    assert_ne!(release["start"]["dateTime"], time(11, 9).as_str());

    // Settled: another round finds nothing to do.
    let sent = s.writes();
    let report = s.pull(id).await;
    assert_eq!((report.changed, report.waiting), (0, 0));
    assert_eq!(s.writes(), sent);
}

#[sqlx::test]
async fn sending_a_kind_elsewhere_moves_its_events(pool: PgPool) {
    const RELEASES: &str = "releases@group.calendar.google.com";
    let s = setup(pool).await;
    s.send_to(SHOOTS, true, &["shoots", "releases"]).await;
    s.push().await;
    assert_eq!(s.titles(SHOOTS).len(), 2);
    let mut tx = audit_tx(&s.pool).await;
    sqlx::query!(
        "UPDATE google_routes SET archived_at = now()
          WHERE group_id = (SELECT pkid FROM google_entry_groups WHERE code = 'releases')"
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    s.send_to(RELEASES, true, &["releases"]).await;
    s.push().await;
    assert_eq!(s.titles(SHOOTS), ["Interview (Hope)"]);
    assert_eq!(s.titles(RELEASES), ["Goes live: Hope on Main"]);
}

#[sqlx::test]
async fn one_calendar_google_cant_reach_doesnt_stop_the_others(pool: PgPool) {
    const LOST: &str = "a-lost@group.calendar.google.com";
    let s = setup(pool).await;
    s.store.lock().unwrap().unshared.push(LOST.into());
    let lost = s.send_to(LOST, true, &["releases", "deadlines"]).await;
    s.send_to(SHOOTS, true, &["shoots"]).await;
    assert!(!sync::push(&s.pool, &s.google).await.unwrap());
    assert_eq!(s.titles(SHOOTS), ["Interview (Hope)"]);
    let problem = sqlx::query_scalar!(
        "SELECT last_error FROM google_calendars WHERE pkid = $1",
        lost
    )
    .fetch_one(&s.pool)
    .await
    .unwrap();
    assert!(problem.unwrap().contains("shared with the service account"));

    // Once it is shared, the next push catches up and the problem clears.
    s.store.lock().unwrap().unshared.clear();
    s.push().await;
    assert!(s.titles(LOST).len() >= 3);
    let problem = sqlx::query_scalar!(
        "SELECT last_error FROM google_calendars WHERE pkid = $1",
        lost
    )
    .fetch_one(&s.pool)
    .await
    .unwrap();
    assert_eq!(problem, None);
}

#[sqlx::test]
async fn a_send_cut_short_leaves_one_event(pool: PgPool) {
    let s = setup(pool).await;
    s.send_to(SHOOTS, true, &["shoots"]).await;
    s.push().await;
    // As if the server stopped after Google had it but before that was saved.
    let mut tx = audit_tx(&s.pool).await;
    sqlx::query!("UPDATE google_events SET etag = NULL, pushed = NULL, google = NULL")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    s.push().await;
    assert_eq!(s.titles(SHOOTS), ["Interview (Hope)"]);
}

// ===== From Google =====

#[sqlx::test]
async fn a_shoot_edited_in_google_changes_here(pool: PgPool) {
    let s = setup(pool).await;
    s.edit("notes = 'Bring keys'").await;
    let id = s.send_to(SHOOTS, true, &["shoots"]).await;
    s.push().await;
    s.in_google(
        SHOOTS,
        "Interview (Hope)",
        json!({
            "summary": "Interview, take two",
            "location": "City hall",
            "description": "Bring <b>two</b> keys<br><br>---- Media calendar ----<br>Video: Hope",
        }),
    );
    assert_eq!(s.pull(id).await.changed, 1);
    let shoot = sqlx::query!(
        "SELECT name, location, notes FROM appointments WHERE pkid = $1",
        s.shoot
    )
    .fetch_one(&s.pool)
    .await
    .unwrap();
    assert_eq!(shoot.name, "Interview, take two");
    assert_eq!(shoot.location.as_deref(), Some("City hall"));
    assert_eq!(shoot.notes, "Bring **two** keys");
    // The video's name comes back onto the title.
    assert_eq!(s.titles(SHOOTS), ["Interview, take two (Hope)"]);

    // The audit log has the change, made by nobody here, and says it came from Google.
    let logged = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM audit_events a JOIN audit_events g USING (request_id)
            WHERE a.action = 'appointments.update' AND a.actor_user_id IS NULL
              AND g.action = 'google.change'"#
    )
    .fetch_one(&s.pool)
    .await
    .unwrap();
    assert_eq!(logged, 1);
}

#[sqlx::test]
async fn an_all_day_event_runs_midnight_to_midnight_there(pool: PgPool) {
    let s = setup(pool).await;
    let id = s.send_to(SHOOTS, true, &["shoots"]).await;
    s.push().await;
    // 14 March 2027 has 23 hours in Toronto: clocks go forward.
    s.in_google(
        SHOOTS,
        "Interview (Hope)",
        json!({ "start": { "date": "2027-03-14", "dateTime": null },
                "end": { "date": "2027-03-15", "dateTime": null } }),
    );
    s.pull(id).await;
    let hours = sqlx::query_scalar!(
        r#"SELECT (extract(epoch FROM ends_at - starts_at) / 3600)::int AS "h!"
             FROM appointments WHERE pkid = $1"#,
        s.shoot
    )
    .fetch_one(&s.pool)
    .await
    .unwrap();
    assert_eq!(s.starts_at().await, "2027-03-14T05:00:00Z");
    assert_eq!(hours, 23);
}

#[sqlx::test]
async fn a_publish_only_calendar_puts_changes_back(pool: PgPool) {
    let s = setup(pool).await;
    let id = s.send_to(SHOOTS, false, &["shoots"]).await;
    s.push().await;
    s.in_google(SHOOTS, "Interview (Hope)", json!({ "summary": "Hacked" }));
    let report = s.pull(id).await;
    assert_eq!((report.changed, report.waiting), (0, 0));
    assert_eq!(s.titles(SHOOTS), ["Interview (Hope)"]);
    s.in_google(SHOOTS, "Interview (Hope)", json!({ "status": "cancelled" }));
    s.pull(id).await;
    assert_eq!(s.titles(SHOOTS), ["Interview (Hope)"], "made again");
    assert!(s.open_question().await.is_none());
}

#[sqlx::test]
async fn a_double_booking_made_in_google_is_refused_and_asked_about(pool: PgPool) {
    let s = setup(pool).await;
    let mut tx = audit_tx(&s.pool).await;
    let user = add_user(&mut tx, "dana").await;
    let other = add_appointment(&mut tx, s.video, "Elsewhere", &time(12, 9), &time(12, 12))
        .await
        .unwrap();
    book_person(&mut tx, s.shoot, user).await.unwrap();
    book_person(&mut tx, other, user).await.unwrap();
    tx.commit().await.unwrap();
    let id = s.send_to(SHOOTS, true, &["shoots"]).await;
    s.push().await;

    s.in_google(
        SHOOTS,
        "Interview (Hope)",
        json!({ "start": { "dateTime": time(12, 10) }, "end": { "dateTime": time(12, 11) } }),
    );
    assert_eq!(s.pull(id).await.waiting, 1);
    assert_eq!(s.starts_at().await, time(10, 14), "unchanged here");
    let (_, question, reason) = s.open_question().await.unwrap();
    assert_eq!(question, "refused");
    assert!(reason.contains("already booked somewhere else"), "{reason}");
    let event = &s
        .on(SHOOTS)
        .into_iter()
        .find(|e| e["summary"] == "Interview (Hope)");
    assert_eq!(
        event.as_ref().unwrap()["start"]["dateTime"],
        time(10, 14).as_str(),
        "and put back there"
    );
}

#[sqlx::test]
async fn when_both_sides_changed_the_app_wins_and_asks(pool: PgPool) {
    let s = setup(pool).await;
    let id = s.send_to(SHOOTS, true, &["shoots"]).await;
    s.push().await;
    s.in_google(
        SHOOTS,
        "Interview (Hope)",
        json!({ "start": { "dateTime": time(11, 9) }, "end": { "dateTime": time(11, 10) },
                "location": "City hall" }),
    );
    s.edit("starts_at = starts_at - interval '1 hour'").await;
    // The push finds Google's version changed, and takes that in before sending its own.
    s.push().await;
    assert_eq!(s.starts_at().await, time(10, 13));
    let event = &s.on(SHOOTS)[0];
    assert_eq!(event["start"]["dateTime"], time(10, 13).as_str());
    assert_eq!(
        event["location"], "City hall",
        "only changed there, so kept"
    );
    let (question, kind, _) = s.open_question().await.unwrap();
    assert_eq!(kind, "conflict");

    let mut browser = s
        .person("producer", &["calendar_sync", "appointments"])
        .await;
    let page = browser.get("/calendar-sync").await;
    assert!(page.body.contains("changed both here and in Google"));
    let token = page.csrf_token();
    let uri = format!("/calendar-sync/questions/{question}");
    browser
        .post(&uri, &[("csrf_token", &token), ("action", "accept")])
        .await;
    assert_eq!(s.starts_at().await, time(11, 9));
    s.push().await;
    assert_eq!(s.on(SHOOTS)[0]["start"]["dateTime"], time(11, 9).as_str());
    assert_eq!(s.pull(id).await.waiting, 0);
}

#[sqlx::test]
async fn deleting_a_shoot_in_google_asks_first(pool: PgPool) {
    let s = setup(pool).await;
    let id = s.send_to(SHOOTS, true, &["shoots"]).await;
    s.push().await;
    let delete = json!({ "status": "cancelled" });
    s.in_google(SHOOTS, "Interview (Hope)", delete.clone());
    assert_eq!(s.pull(id).await.waiting, 1);
    s.push().await;
    assert!(s.on(SHOOTS).is_empty(), "stays off Google while it waits");
    let (question, kind, _) = s.open_question().await.unwrap();
    assert_eq!(kind, "deleted");

    // Someone who can't archive shoots here can't do it through Google either.
    let mut tx = audit_tx(&s.pool).await;
    let user = add_user(&mut tx, "camera").await;
    grant_on_calendar(&mut tx, user, s.calendar, &["calendar_sync"], true).await;
    grant_on_calendar(&mut tx, user, s.calendar, &["appointments"], false).await;
    tx.commit().await.unwrap();
    let app = build_router(
        s.pool.clone(),
        Config {
            google: Some(s.google.clone()),
            ..config()
        },
    )
    .await
    .unwrap();
    let mut camera = Browser::with(app);
    camera.sign_in("camera", GOOD_PASSWORD).await;
    let page = camera.get("/calendar-sync").await;
    assert!(page.body.contains("Put it back in Google"));
    assert!(!page.body.contains("Archive the appointment"));
    let token = page.csrf_token();
    let uri = format!("/calendar-sync/questions/{question}");
    let refused = camera
        .post(&uri, &[("csrf_token", &token), ("action", "accept")])
        .await;
    assert_eq!(refused.status, 403);

    // They can put it back.
    camera
        .post(&uri, &[("csrf_token", &token), ("action", "keep")])
        .await;
    s.push().await;
    assert_eq!(s.titles(SHOOTS), ["Interview (Hope)"]);

    // Deleted again, and this time a producer agrees.
    s.in_google(SHOOTS, "Interview (Hope)", delete);
    s.pull(id).await;
    let (question, _, _) = s.open_question().await.unwrap();
    let mut producer = s
        .person("producer", &["calendar_sync", "appointments"])
        .await;
    let token = producer.get("/calendar-sync").await.csrf_token();
    producer
        .post(
            &format!("/calendar-sync/questions/{question}"),
            &[("csrf_token", &token), ("action", "accept")],
        )
        .await;
    let archived = sqlx::query_scalar!(
        r#"SELECT archived_at IS NOT NULL AS "a!" FROM appointments WHERE pkid = $1"#,
        s.shoot
    )
    .fetch_one(&s.pool)
    .await
    .unwrap();
    assert!(archived);
    s.push().await;
    assert!(s.on(SHOOTS).is_empty());
}

#[sqlx::test]
async fn a_new_shoot_in_google_becomes_an_appointment_once_someone_agrees(pool: PgPool) {
    let s = setup(pool).await;
    let id = s.send_to(SHOOTS, true, &["shoots"]).await;
    s.push().await;
    let add = |id: &str, title: &str| {
        s.store.lock().unwrap().save(
            SHOOTS,
            json!({ "id": id, "status": "confirmed", "summary": title, "location": "Pier 4",
                    "start": { "dateTime": time(15, 9) }, "end": { "dateTime": time(15, 11) } }),
        );
    };
    add("phone1", "Shoot: Hope pickups");
    add("phone2", "Dentist");
    assert_eq!(
        s.pull(id).await.waiting,
        1,
        "the dentist is nobody's business"
    );
    assert_eq!(s.pull(id).await.waiting, 0);

    let find = sqlx::query!("SELECT pkid, video_id FROM google_finds")
        .fetch_one(&s.pool)
        .await
        .unwrap();
    assert_eq!(find.video_id, Some(s.video), "guessed from the title");
    let mut browser = s
        .person("producer", &["calendar_sync", "appointments"])
        .await;
    let page = browser.get("/calendar-sync").await;
    assert!(page.body.contains("Shoot: Hope pickups"));
    assert!(!page.body.contains("Dentist"));
    let token = page.csrf_token();
    let uri = format!("/calendar-sync/new/{}", find.pkid);
    let video = s.video.to_string();
    let form = [
        ("csrf_token", token.as_str()),
        ("action", "add"),
        ("video_id", &video),
        ("name", "Pickups"),
    ];
    let added = browser.post(&uri, &form).await;
    assert_eq!(added.location.as_deref(), Some("/calendar-sync?done=added"));
    let again = browser.post(&uri, &form).await;
    assert!(again.body.contains("already settled"));

    // The same event carries on as the appointment's; there is no second one.
    s.push().await;
    assert_eq!(
        s.titles(SHOOTS),
        ["Dentist", "Interview (Hope)", "Pickups (Hope)"]
    );
    let place = sqlx::query_scalar!("SELECT location FROM appointments WHERE name = 'Pickups'")
        .fetch_one(&s.pool)
        .await
        .unwrap();
    assert_eq!(place.as_deref(), Some("Pier 4"));
    assert_eq!(s.pull(id).await.waiting, 0);
}

#[sqlx::test]
async fn a_forgotten_sync_token_reads_everything_again(pool: PgPool) {
    let s = setup(pool).await;
    let id = s.send_to(SHOOTS, true, &["shoots"]).await;
    s.push().await;
    s.pull(id).await;
    s.in_google(SHOOTS, "Interview (Hope)", json!({ "location": "Pier 4" }));
    {
        let mut store = s.store.lock().unwrap();
        store.changes += 1;
        store.forgotten = store.changes;
    }
    assert_eq!(s.pull(id).await.changed, 1);
}

// ===== Who may =====

#[sqlx::test]
async fn only_roles_with_modify_may_read_google_now(pool: PgPool) {
    let s = setup(pool).await;
    s.send_to(SHOOTS, true, &["shoots"]).await;
    let mut producer = s
        .person("producer", &["calendar_sync", "appointments"])
        .await;
    let page = producer.get("/calendar-sync").await;
    assert!(page.body.contains("Read Google now"));
    let token = page.csrf_token();
    let done = producer
        .post("/calendar-sync/pull", &[("csrf_token", &token)])
        .await;
    assert!(
        done.body.contains("Read 1 Google calendar."),
        "{}",
        done.body
    );
    assert_eq!(s.titles(SHOOTS), ["Interview (Hope)"]);

    let mut tx = audit_tx(&s.pool).await;
    let user = add_user(&mut tx, "viewer").await;
    grant_on_calendar(&mut tx, user, s.calendar, &["calendar_sync"], false).await;
    tx.commit().await.unwrap();
    let mut viewer = Browser::new(&s.pool).await;
    viewer.sign_in("viewer", GOOD_PASSWORD).await;
    let page = viewer.get("/calendar-sync").await;
    assert_eq!(page.status, 200);
    assert!(!page.body.contains("Read Google now"));
    let token = page.csrf_token();
    let refused = viewer
        .post("/calendar-sync/pull", &[("csrf_token", &token)])
        .await;
    assert_eq!(refused.status, 403);

    let (_, mut nobody) = plain_browser(&s.pool, "nobody").await;
    assert_eq!(nobody.get("/calendar-sync").await.status, 403);
}

#[sqlx::test]
async fn an_admin_sets_it_up_from_the_screens(pool: PgPool) {
    let s = setup(pool).await;
    let (_, mut admin) = admin_browser(&s.pool, "boss").await;
    let token = admin.get("/admin/google-calendars/new").await.csrf_token();
    let page = admin
        .post(
            "/admin/google-calendars",
            &[
                ("csrf_token", &token),
                ("name", "All"),
                ("address", "nonsense"),
            ],
        )
        .await;
    assert!(page.body.contains("as Google shows it"), "{}", page.body);
    let form = [
        ("csrf_token", token.as_str()),
        ("name", "All"),
        ("address", SHOOTS),
        ("takes_changes", "true"),
    ];
    assert!(admin
        .post("/admin/google-calendars", &form)
        .await
        .location
        .is_some());
    let page = admin.get("/admin/google-routes/new").await;
    assert!(page.body.contains("Shoots and other appointments"));
    let google = sqlx::query_scalar!("SELECT pkid FROM google_calendars")
        .fetch_one(&s.pool)
        .await
        .unwrap()
        .to_string();
    let group = sqlx::query_scalar!("SELECT pkid FROM google_entry_groups WHERE code = 'shoots'")
        .fetch_one(&s.pool)
        .await
        .unwrap()
        .to_string();
    let calendar = s.calendar.to_string();
    let form = [
        ("csrf_token", token.as_str()),
        ("calendar_id", &calendar),
        ("group_id", &group),
        ("google_calendar_id", &google),
    ];
    assert!(admin
        .post("/admin/google-routes", &form)
        .await
        .location
        .is_some());
    let twice = admin.post("/admin/google-routes", &form).await;
    assert!(twice.body.contains("already go to a Google calendar"));
    s.push().await;
    assert_eq!(s.titles(SHOOTS), ["Interview (Hope)"]);

    // Its events would be lost track of at another address.
    let uri = format!("/admin/google-calendars/{google}");
    let moved = admin
        .post(
            &uri,
            &[
                ("csrf_token", &token),
                ("name", "All"),
                ("address", "other@group.calendar.google.com"),
            ],
        )
        .await;
    assert!(moved.body.contains("ID can&#39;t change") || moved.body.contains("ID can't change"));

    // How often Google is read.
    for (typed, saved) in [("30", Some(30)), ("", None), ("2", None), ("soon", None)] {
        let page = admin
            .post(
                "/admin/settings/google",
                &[("csrf_token", &token), ("minutes", typed)],
            )
            .await;
        assert_eq!(page.location.is_some(), typed == "30" || typed.is_empty());
        let now = sqlx::query_scalar!("SELECT google_pull_minutes FROM app_settings")
            .fetch_one(&s.pool)
            .await
            .unwrap();
        assert_eq!(now, saved, "{typed}");
    }

    // Archiving the Google calendar takes everything off it.
    admin
        .post(&format!("{uri}/archive"), &[("csrf_token", &token)])
        .await;
    s.push().await;
    assert!(s.on(SHOOTS).is_empty());
}

/// The running server hears of a change by itself, and sends it.
#[sqlx::test]
async fn a_change_is_sent_without_anyone_asking(pool: PgPool) {
    let s = setup(pool).await;
    s.send_to(SHOOTS, true, &["shoots"]).await;
    media_calendar_manager::google::keep_in_step(s.pool.clone(), s.google.clone());
    let wait_for = async |title: &str| {
        for _ in 0..150 {
            if s.titles(SHOOTS) == [title] {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        panic!("{title} never arrived: {:?}", s.titles(SHOOTS));
    };
    wait_for("Interview (Hope)").await;
    s.edit("name = 'Re-shoot'").await;
    wait_for("Re-shoot (Hope)").await;
}
