//! The two directions. [`push`] compares what should be on Google (`google_entries`) with what
//! the app has there (`google_events`) and sends the difference. [`pull`] reads what changed in
//! each Google calendar since the last read and takes it in: a shoot's changes are applied, or
//! wait for a person when they don't fit; anything else changed there is sent again as it was.
//!
//! Every event is known by its own id, never by which calendar it is on, so any number of
//! calendars and kinds of entry can share one Google calendar.
//!
//! Changes taken from Google name nobody in the audit log: Google doesn't say who made them.

use std::collections::HashMap;

use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde_json::json;
use sqlx::{Connection, PgConnection, PgPool};
use uuid::Uuid;

use super::{
    client::{self, Client},
    event::{self, Body, Event, Video, When},
    Google,
};
use crate::{
    audit::{self, RequestMeta},
    crud::write::refusal_message,
    shoots::appointments,
};

/// Entries are put on Google from this long ago to a year ahead. One already there stays.
const DAYS_BACK: i32 = 30;
const DAYS_AHEAD: i32 = 366;

fn meta() -> RequestMeta {
    RequestMeta::server("google calendar sync")
}

/// One thing that should be on Google.
struct Entry {
    google_calendar_id: Uuid,
    calendar_id: Uuid,
    kind: String,
    subject_id: Uuid,
    state_id: Option<Uuid>,
    video: String,
    /// The app's notes don't fit Google, so what comes back for them is never read.
    notes_cut: bool,
    body: Body,
}

/// What should be on Google by entry key: everything due in the window or already there, or
/// just the entry with key `only`.
async fn entries(
    conn: &mut PgConnection,
    only: Option<&str>,
) -> Result<HashMap<String, Entry>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT e.entry_key AS "entry_key!", e.google_calendar_id AS "google_calendar_id!",
                  e.calendar_id AS "calendar_id!", e.kind AS "kind!", e.subject_id AS "subject_id!",
                  e.state_id AS "state_id?", e.label AS "label!", e.due_at AS "due_at!",
                  e.done_at IS NOT NULL AS "done!", e.working_title AS "working_title!",
                  e.episode_number AS "episode_number?", e.series AS "series!",
                  g.takes_changes AS "takes_changes!",
                  a.name AS "name?", a.ends_at AS "ends_at?", a.notes AS "notes?",
                  coalesce(a.location, l.name, '') AS "location!"
             FROM google_entries e
             JOIN google_calendars g ON g.pkid = e.google_calendar_id
             LEFT JOIN appointments a ON e.kind = 'appointment' AND a.pkid = e.subject_id
             LEFT JOIN locations l ON l.pkid = a.location_id AND l.archived_at IS NULL
            WHERE ($1::text IS NULL OR e.entry_key = $1) AND e.due_at IS NOT NULL
              AND ((e.due_at >= now() - make_interval(days => $2)
                    AND e.due_at < now() + make_interval(days => $3))
                   OR e.entry_key IN (SELECT x.entry_key FROM google_events x
                                       WHERE x.archived_at IS NULL))"#,
        only,
        DAYS_BACK,
        DAYS_AHEAD
    )
    .fetch_all(conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            let video = Video {
                title: &r.working_title,
                series: &r.series,
                episode: r.episode_number,
            };
            let mut notes_cut = false;
            let body = match (&r.name, r.ends_at) {
                (Some(name), Some(ends_at)) => {
                    let notes = r.notes.as_deref().unwrap_or_default();
                    notes_cut = event::notes_too_long(notes);
                    event::shoot(
                        name,
                        r.due_at,
                        ends_at,
                        &r.location,
                        notes,
                        &video,
                        r.takes_changes,
                    )
                }
                _ => event::deadline(&r.kind, &r.label, r.due_at, r.done, &video),
            };
            let entry = Entry {
                google_calendar_id: r.google_calendar_id,
                calendar_id: r.calendar_id,
                kind: r.kind,
                subject_id: r.subject_id,
                state_id: r.state_id,
                video: r.working_title,
                notes_cut,
                body,
            };
            (r.entry_key, entry)
        })
        .collect())
}

/// One event the app has on Google.
struct Link {
    pkid: Uuid,
    google_calendar_id: Uuid,
    address: String,
    event_id: String,
    entry_key: String,
    etag: Option<String>,
    pushed: Option<serde_json::Value>,
    gone: bool,
}

impl Link {
    fn needs(&self, body: &Body) -> bool {
        self.pushed
            .as_ref()
            .and_then(|pushed| serde_json::from_value::<Body>(pushed.clone()).ok())
            .as_ref()
            != Some(body)
    }
}

/// Why the sync stopped: the database, or Google.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Google(#[from] client::Error),
}

/// What a read of Google did, for the person who asked for it.
#[derive(Debug, Default)]
pub struct Report {
    /// Google calendars read to the end.
    pub read: usize,
    /// Shoots changed here to match Google.
    pub changed: usize,
    /// Questions and new events now waiting for a person.
    pub waiting: usize,
    /// Google calendars something went wrong with, by name.
    pub failed: Vec<(String, String)>,
}

/// Sends Google everything that is not there yet, has changed, or shouldn't be there any more.
/// Returns whether all of it worked; what didn't is on the Google calendar's `last_error`, and
/// is sent the next time.
pub async fn push(pool: &PgPool, google: &Google) -> Result<bool, sqlx::Error> {
    let _one_at_a_time = google.lock.lock().await;
    push_locked(pool, &google.client).await
}

async fn push_locked(pool: &PgPool, client: &Client) -> Result<bool, sqlx::Error> {
    let mut conn = pool.acquire().await?;
    let anything = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM google_routes WHERE archived_at IS NULL)
               OR EXISTS (SELECT 1 FROM google_events WHERE archived_at IS NULL) AS "any!""#
    )
    .fetch_one(&mut *conn)
    .await?;
    if !anything {
        return Ok(true);
    }
    let mut wanted = entries(&mut conn, None).await?;
    let links = sqlx::query_as!(
        Link,
        r#"SELECT pkid, google_calendar_id, address, event_id, entry_key AS "entry_key!", etag,
                  pushed, gone_at IS NOT NULL AS "gone!"
             FROM google_events WHERE archived_at IS NULL"#
    )
    .fetch_all(&mut *conn)
    .await?;
    let addresses: HashMap<Uuid, String> =
        sqlx::query!("SELECT pkid, address FROM google_calendars WHERE archived_at IS NULL")
            .fetch_all(&mut *conn)
            .await?
            .into_iter()
            .map(|r| (r.pkid, r.address))
            .collect();
    drop(conn);

    // How each Google calendar spoken to went. After one failure the rest of its events wait.
    let mut went: HashMap<Uuid, Option<String>> = HashMap::new();
    let failed =
        |went: &HashMap<Uuid, Option<String>>, id: &Uuid| went.get(id).is_some_and(Option::is_some);
    let note = |went: &mut HashMap<Uuid, Option<String>>, id: Uuid, result: Result<(), Error>| {
        let problem = match result {
            Ok(()) => None,
            Err(Error::Database(err)) => return Err(err),
            Err(Error::Google(err)) => {
                tracing::warn!("sending to a Google calendar failed: {err}");
                Some(err.in_words())
            }
        };
        went.insert(id, problem);
        Ok(())
    };

    for link in links {
        let stays = wanted
            .get(&link.entry_key)
            .is_some_and(|e| e.google_calendar_id == link.google_calendar_id);
        if failed(&went, &link.google_calendar_id) {
            // Still there, so it isn't created somewhere else either.
            wanted.remove(&link.entry_key);
            continue;
        }
        if !stays {
            // Archived, or sent to another Google calendar now: off this one first.
            let result = take_off(pool, client, &link).await;
            if result.is_err() {
                wanted.remove(&link.entry_key);
            }
            note(&mut went, link.google_calendar_id, result)?;
        } else if let Some(entry) = wanted.remove(&link.entry_key) {
            if !link.gone && link.needs(&entry.body) {
                let id = link.google_calendar_id;
                note(&mut went, id, send(pool, client, link, entry.body).await)?;
            }
        }
    }

    let mut new: Vec<Entry> = wanted.into_values().collect();
    new.sort_by_key(|entry| entry.body.starts_at);
    for entry in new {
        let id = entry.google_calendar_id;
        let Some(address) = addresses.get(&id) else {
            continue;
        };
        if !failed(&went, &id) {
            let link = add_link(pool, &entry, address).await?;
            note(&mut went, id, send(pool, client, link, entry.body).await)?;
        }
    }

    let all_well = went.values().all(Option::is_none);
    let mut tx = audit::begin(pool, None, &meta()).await?;
    for (id, problem) in went {
        sqlx::query!(
            "UPDATE google_calendars SET last_error = $2 WHERE pkid = $1",
            id,
            problem
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(all_well)
}

/// Records that `entry` is (about to be) on Google. The event's id is chosen here, before
/// Google hears of it, so a send cut short never leaves two copies.
async fn add_link(pool: &PgPool, entry: &Entry, address: &str) -> Result<Link, sqlx::Error> {
    let mut tx = audit::begin(pool, None, &meta()).await?;
    // Google takes ids of the letters a to v and digits; a UUID's hex fits.
    let event_id = Uuid::new_v4().simple().to_string();
    let link = sqlx::query!(
        r#"INSERT INTO google_events (google_calendar_id, address, event_id, calendar_id, kind,
                                      video_id, publication_id, milestone_id, appointment_id,
                                      shoot_need_id, state_id)
           VALUES ($1, $2, $3, $4, $5,
                   CASE WHEN $5 IN ('finish', 'stage') THEN $6::uuid END,
                   CASE WHEN $5 IN ('go_live', 'upload') THEN $6::uuid END,
                   CASE WHEN $5 = 'milestone' THEN $6::uuid END,
                   CASE WHEN $5 = 'appointment' THEN $6::uuid END,
                   CASE WHEN $5 = 'shoot_need' THEN $6::uuid END, $7)
           RETURNING pkid, entry_key AS "entry_key!""#,
        entry.google_calendar_id,
        address,
        event_id,
        entry.calendar_id,
        entry.kind,
        entry.subject_id,
        entry.state_id,
    )
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Link {
        pkid: link.pkid,
        google_calendar_id: entry.google_calendar_id,
        address: address.to_string(),
        event_id,
        entry_key: link.entry_key,
        etag: None,
        pushed: None,
        gone: false,
    })
}

/// Deletes the event from Google and closes its row. An event already gone, or on a calendar
/// that is no longer shared with the app, just closes.
async fn take_off(pool: &PgPool, client: &Client, link: &Link) -> Result<(), Error> {
    if !link.gone {
        match client.delete(&link.address, &link.event_id).await {
            Ok(()) => {}
            Err(err) if err.out_of_reach() => {}
            Err(err) => return Err(err.into()),
        }
    }
    let mut tx = audit::begin(pool, None, &meta()).await?;
    close(&mut tx, link.pkid).await?;
    tx.commit().await?;
    Ok(())
}

/// Closes an event's row, and any question about it: there is nothing left to answer. If its
/// entry should still be on Google, the next push makes a new event.
pub(super) async fn close(conn: &mut PgConnection, link: Uuid) -> Result<(), sqlx::Error> {
    settle(conn, link, false).await?;
    sqlx::query!(
        "UPDATE google_events SET archived_at = now() WHERE pkid = $1 AND archived_at IS NULL",
        link
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Answers the open question about an event, if there is one.
pub(super) async fn settle(
    conn: &mut PgConnection,
    link: Uuid,
    accepted: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE google_questions SET answered_at = now(), accepted = $2
          WHERE google_event_id = $1 AND answered_at IS NULL",
        link,
        accepted
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Makes the event on Google say `body`. If someone changed it there since the last read, that
/// change is taken in first, so a send never wipes out an edit nobody has seen.
async fn send(pool: &PgPool, client: &Client, link: Link, body: Body) -> Result<(), Error> {
    let mut etag = link.etag.clone();
    let mut body = body;
    // Twice: once more after taking in a change. A change arriving in between waits its turn.
    for _ in 0..2 {
        let sent = match &etag {
            None => {
                let mut json = body.to_json(false);
                json["id"] = json!(link.event_id);
                client.insert(&link.address, &json).await
            }
            Some(etag) => {
                client
                    .patch(&link.address, &link.event_id, etag, &body.to_json(true))
                    .await
            }
        };
        match sent {
            Ok(event) => {
                save_sent(pool, &link, &body, &event).await?;
                return Ok(());
            }
            // An earlier send got through but was cut short before it was saved here.
            Err(err) if err.already_there() && etag.is_none() => {
                etag = Some(client.get(&link.address, &link.event_id).await?.etag);
            }
            Err(err) if etag.is_some() && (err.changed_since() || err.gone()) => {
                let event = match client.get(&link.address, &link.event_id).await {
                    Ok(event) => event,
                    Err(err) if err.gone() => Event::gone(&link.event_id),
                    Err(err) => return Err(err.into()),
                };
                take_in(pool, link.pkid, &event, "UTC").await?;
                let mut conn = pool.acquire().await?;
                let now = sqlx::query!(
                    r#"SELECT etag, gone_at IS NULL AND archived_at IS NULL AS "live!"
                         FROM google_events WHERE pkid = $1"#,
                    link.pkid
                )
                .fetch_one(&mut *conn)
                .await?;
                match entries(&mut conn, Some(&link.entry_key))
                    .await?
                    .remove(&link.entry_key)
                {
                    Some(entry) if now.live => {
                        etag = now.etag;
                        body = entry.body;
                    }
                    _ => return Ok(()),
                }
            }
            Err(err) if err.about_the_event() => {
                tracing::warn!("Google refused one event: {err}");
                let mut tx = audit::begin(pool, None, &meta()).await?;
                // Counts as sent, so it isn't tried again until it changes.
                sqlx::query!(
                    "UPDATE google_events SET push_error = $2, pushed = $3 WHERE pkid = $1",
                    link.pkid,
                    err.in_words(),
                    json!(body)
                )
                .execute(&mut *tx)
                .await?;
                tx.commit().await?;
                return Ok(());
            }
            Err(err) => return Err(err.into()),
        }
    }
    Ok(())
}

/// Saves what was sent, and what Google made of it: later edits there are found by comparing
/// with Google's own copy, which may tidy the text.
async fn save_sent(
    pool: &PgPool,
    link: &Link,
    body: &Body,
    event: &Event,
) -> Result<(), sqlx::Error> {
    let at = |when: &Option<When>, sent| when.as_ref().and_then(|w| w.date_time).unwrap_or(sent);
    let google = event.body(
        at(&event.start, body.starts_at),
        at(&event.end, body.ends_at),
    );
    let mut tx = audit::begin(pool, None, &meta()).await?;
    sqlx::query!(
        "UPDATE google_events SET etag = $2, pushed = $3, google = $4, push_error = NULL
          WHERE pkid = $1",
        link.pkid,
        event.etag,
        json!(body),
        json!(google)
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

// ===== From Google =====

/// What someone wants a shoot to say; None leaves that part alone.
#[derive(Debug, Default)]
pub(super) struct Change {
    pub name: Option<String>,
    pub times: Option<(DateTime<Utc>, DateTime<Utc>)>,
    pub location: Option<String>,
    pub notes: Option<String>,
}

impl Change {
    fn is_empty(&self) -> bool {
        self.name.is_none()
            && self.times.is_none()
            && self.location.is_none()
            && self.notes.is_none()
    }

    /// Changes the appointment. The database refuses what doesn't fit, such as a double booking.
    pub async fn apply(&self, conn: &mut PgConnection, id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE appointments
                SET name = coalesce($2, name), starts_at = coalesce($3, starts_at),
                    ends_at = coalesce($4, ends_at), notes = coalesce($5, notes),
                    location = CASE WHEN $6::text IS NULL THEN location
                                    ELSE nullif(btrim($6), '') END
              WHERE pkid = $1 AND archived_at IS NULL",
            id,
            self.name,
            self.times.map(|t| t.0),
            self.times.map(|t| t.1),
            self.notes,
            self.location
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    async fn ask(
        &self,
        conn: &mut PgConnection,
        link: Uuid,
        question: &str,
        reason: &str,
    ) -> Result<(), sqlx::Error> {
        // The newest change in Google is the one to decide on.
        settle(conn, link, false).await?;
        sqlx::query!(
            "INSERT INTO google_questions (calendar_id, google_event_id, question, reason, name,
                                           starts_at, ends_at, location, notes)
             SELECT calendar_id, pkid, $2, $3, $4, $5, $6, $7, $8
               FROM google_events WHERE pkid = $1",
            link,
            question,
            reason,
            self.name,
            self.times.map(|t| t.0),
            self.times.map(|t| t.1),
            self.location,
            self.notes
        )
        .execute(conn)
        .await?;
        Ok(())
    }
}

/// What taking in one event did.
#[derive(Debug, PartialEq, Eq)]
enum Taken {
    Nothing,
    Changed,
    Asked,
}

/// Takes in an event of the app's as it is on Google now. A part changed only there is applied;
/// changed on both sides, the app's stays and a person is asked. `zone` is the Google
/// calendar's, for all-day events.
async fn take_in(
    pool: &PgPool,
    link: Uuid,
    event: &Event,
    zone: &str,
) -> Result<Taken, sqlx::Error> {
    let meta = meta();
    let mut tx = audit::begin(pool, None, &meta).await?;
    let row = sqlx::query!(
        r#"SELECT l.kind, l.appointment_id, l.entry_key AS "entry_key!", l.etag, l.pushed, l.google,
                  l.gone_at IS NOT NULL AS "gone!", g.takes_changes
             FROM google_events l JOIN google_calendars g ON g.pkid = l.google_calendar_id
            WHERE l.pkid = $1 AND l.archived_at IS NULL FOR UPDATE OF l"#,
        link
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        return Ok(Taken::Nothing);
    };
    // The app's own change coming back.
    if !event.deleted() && !row.gone && row.etag.as_deref() == Some(event.etag.as_str()) {
        return Ok(Taken::Nothing);
    }
    // Only a shoot on a calendar that takes changes can change from Google.
    let shoot = row.appointment_id.filter(|_| row.takes_changes);

    if event.deleted() {
        let taken = match shoot {
            Some(_) if row.gone => Taken::Nothing,
            Some(_) => {
                sqlx::query!(
                    "UPDATE google_events SET gone_at = now() WHERE pkid = $1",
                    link
                )
                .execute(&mut *tx)
                .await?;
                Change::default().ask(&mut tx, link, "deleted", "").await?;
                Taken::Asked
            }
            None => {
                close(&mut tx, link).await?;
                Taken::Nothing
            }
        };
        tx.commit().await?;
        return Ok(taken);
    }
    if row.gone {
        // Put back in Google by hand.
        settle(&mut tx, link, false).await?;
    }

    let Some((starts_at, ends_at)) = times(&mut tx, event, zone).await? else {
        return Ok(Taken::Nothing);
    };
    let seen = event.body(starts_at, ends_at);
    let read = |saved: Option<serde_json::Value>| {
        saved.and_then(|value| serde_json::from_value::<Body>(value).ok())
    };
    let pushed = read(row.pushed);
    let before = read(row.google).or_else(|| pushed.clone());
    let Some(before) = before else {
        return Ok(Taken::Nothing);
    };
    let same_times = |a: &Body, b: &Body| (a.starts_at, a.ends_at) == (b.starts_at, b.ends_at);
    let moved = !same_times(&seen, &before);
    let renamed = seen.summary != before.summary;
    let relocated = seen.location != before.location;
    let reworded = seen.description != before.description;

    let mut resend = event.repeats();
    let mut taken = Taken::Nothing;
    let entry = entries(&mut tx, Some(&row.entry_key))
        .await?
        .remove(&row.entry_key);
    match (shoot, entry) {
        (Some(appointment), Some(entry)) => {
            let ours = &entry.body;
            let sent = pushed.as_ref().unwrap_or(ours);
            let mut change = Change::default();
            let mut clash = Change::default();
            if moved {
                let wants = Some((seen.starts_at, seen.ends_at));
                if same_times(ours, sent) {
                    change.times = wants;
                } else if !same_times(ours, &seen) {
                    clash.times = wants;
                }
            }
            if renamed {
                match event::name_in(&seen.summary, &entry.video) {
                    // A title emptied in Google is put back.
                    None => resend = true,
                    wants if ours.summary == sent.summary => change.name = wants,
                    wants if ours.summary != seen.summary => clash.name = wants,
                    _ => {}
                }
            }
            if relocated {
                let wants = Some(seen.location.trim().to_string());
                if ours.location == sent.location {
                    change.location = wants;
                } else if ours.location != seen.location {
                    clash.location = wants;
                }
            }
            if reworded {
                let wants = event::notes_in(&seen.description);
                if entry.notes_cut {
                    resend = true;
                } else if ours.description == sent.description {
                    // Not when only the footer was touched.
                    if wants != event::notes_in(&ours.description) {
                        change.notes = Some(wants);
                    } else {
                        resend = true;
                    }
                } else if wants != event::notes_in(&ours.description) {
                    clash.notes = Some(wants);
                }
            }
            if !change.is_empty() {
                let mut attempt = tx.begin().await?;
                match change.apply(&mut attempt, appointment).await {
                    Ok(()) => {
                        attempt.commit().await?;
                        settle(&mut tx, link, false).await?;
                        audit::record(
                            &mut tx,
                            &meta,
                            audit::Event {
                                action: "google.change",
                                actor: None,
                                user: None,
                                details: json!({ "appointment": appointment, "title": seen.summary }),
                            },
                        )
                        .await?;
                        taken = Taken::Changed;
                    }
                    Err(err) => {
                        attempt.rollback().await?;
                        let Some(reason) = refusal_message(&err, appointments::explain) else {
                            return Err(err);
                        };
                        resend = true;
                        change.ask(&mut tx, link, "refused", &reason).await?;
                        taken = Taken::Asked;
                    }
                }
            }
            if !clash.is_empty() {
                resend = true;
                // One question at a time: a refused change and a clash become one.
                if taken == Taken::Asked {
                    clash = Change {
                        name: clash.name.or(change.name),
                        times: clash.times.or(change.times),
                        location: clash.location.or(change.location),
                        notes: clash.notes.or(change.notes),
                    };
                }
                clash.ask(&mut tx, link, "conflict", "").await?;
                taken = Taken::Asked;
            }
        }
        _ => resend |= moved || renamed || relocated || reworded,
    }
    sqlx::query!(
        "UPDATE google_events
            SET etag = $2, google = $3, gone_at = NULL, pushed = CASE WHEN $4 THEN NULL ELSE pushed END
          WHERE pkid = $1",
        link,
        event.etag,
        json!(seen),
        resend
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(taken)
}

/// An event's start and end. An all-day event runs from midnight to midnight in `zone`.
async fn times(
    conn: &mut PgConnection,
    event: &Event,
    zone: &str,
) -> Result<Option<(DateTime<Utc>, DateTime<Utc>)>, sqlx::Error> {
    let (Some(start), Some(end)) = (&event.start, &event.end) else {
        return Ok(None);
    };
    let (Some(start), Some(end)) = (
        instant(&mut *conn, start, zone).await?,
        instant(&mut *conn, end, zone).await?,
    ) else {
        return Ok(None);
    };
    Ok(Some((start, end)))
}

async fn instant(
    conn: &mut PgConnection,
    when: &When,
    zone: &str,
) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    match (when.date_time, when.date) {
        (Some(time), _) => Ok(Some(time)),
        (None, Some(day)) => midnight(conn, day, zone).await.map(Some),
        (None, None) => Ok(None),
    }
}

async fn midnight(
    conn: &mut PgConnection,
    day: NaiveDate,
    zone: &str,
) -> Result<DateTime<Utc>, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT local_to_utc($1::date::timestamp,
                               coalesce((SELECT name FROM pg_timezone_names WHERE name = $2), 'UTC'))
                  AS "at!""#,
        day,
        zone
    )
    .fetch_one(conn)
    .await
}

/// Reads the Google calendars in `which`, takes in what changed, then sends back whatever that
/// leaves different.
pub async fn pull(pool: &PgPool, google: &Google, which: &[Uuid]) -> Result<Report, sqlx::Error> {
    let _one_at_a_time = google.lock.lock().await;
    let mut report = Report::default();
    let calendars = sqlx::query!(
        "SELECT pkid, name FROM google_calendars
          WHERE pkid = ANY($1) AND archived_at IS NULL ORDER BY lower(name)",
        which
    )
    .fetch_all(pool)
    .await?;
    let mut read = Vec::new();
    for calendar in calendars {
        let problem = match pull_one(pool, &google.client, calendar.pkid, &mut report).await {
            Ok(()) => {
                read.push((calendar.pkid, calendar.name));
                None
            }
            Err(Error::Database(err)) => return Err(err),
            Err(Error::Google(err)) => {
                tracing::warn!("reading a Google calendar failed: {err}");
                report.failed.push((calendar.name, err.in_words()));
                Some(err.in_words())
            }
        };
        let mut tx = audit::begin(pool, None, &meta()).await?;
        sqlx::query!(
            "UPDATE google_calendars
                SET last_tried_at = now(), last_error = $2,
                    last_pulled_at = CASE WHEN $2::text IS NULL THEN now() ELSE last_pulled_at END
              WHERE pkid = $1",
            calendar.pkid,
            problem
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
    }
    push_locked(pool, &google.client).await?;
    // Reading may work where sending doesn't, such as a calendar shared to look at only.
    for (id, name) in read {
        let problem = sqlx::query_scalar!(
            "SELECT last_error FROM google_calendars WHERE pkid = $1",
            id
        )
        .fetch_one(pool)
        .await?;
        match problem {
            Some(problem) => report.failed.push((name, problem)),
            None => report.read += 1,
        }
    }
    Ok(report)
}

async fn pull_one(
    pool: &PgPool,
    client: &Client,
    id: Uuid,
    report: &mut Report,
) -> Result<(), Error> {
    let calendar = sqlx::query!(
        r#"SELECT g.address, g.sync_token,
                  g.takes_changes AND EXISTS (
                      SELECT 1 FROM google_routes r
                        JOIN google_entry_groups k ON k.pkid = r.group_id AND k.code = 'shoots'
                       WHERE r.google_calendar_id = g.pkid
                         AND r.archived_at IS NULL) AS "takes_new!"
             FROM google_calendars g WHERE g.pkid = $1"#,
        id
    )
    .fetch_one(pool)
    .await?;
    let since = Utc::now() - Duration::days(i64::from(DAYS_BACK));
    let mut token = calendar.sync_token;
    let mut page: Option<String> = None;
    let next = loop {
        let read = client
            .list(&calendar.address, token.as_deref(), since, page.as_deref())
            .await;
        let read = match read {
            // Google forgot where we were: read it all again.
            Err(err) if token.is_some() && err.stale_token() => {
                token = None;
                page = None;
                continue;
            }
            read => read?,
        };
        let zone = read.time_zone.as_deref().unwrap_or("UTC");
        for event in &read.items {
            let link = sqlx::query_scalar!(
                "SELECT pkid FROM google_events
                  WHERE google_calendar_id = $1 AND event_id = $2 AND archived_at IS NULL",
                id,
                event.id
            )
            .fetch_optional(pool)
            .await?;
            match link {
                Some(link) => match take_in(pool, link, event, zone).await? {
                    Taken::Nothing => {}
                    Taken::Changed => report.changed += 1,
                    Taken::Asked => report.waiting += 1,
                },
                None => {
                    if calendar.takes_new && note_new(pool, id, event, zone).await? {
                        report.waiting += 1;
                    }
                }
            }
        }
        match read.next_page_token {
            Some(next) => page = Some(next),
            None => break read.next_sync_token,
        }
    };
    let mut tx = audit::begin(pool, None, &meta()).await?;
    sqlx::query!(
        "UPDATE google_calendars SET sync_token = $2 WHERE pkid = $1",
        id,
        next
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Lists a new event in Google whose title says it is a shoot, or brings one already listed up
/// to date. Returns whether it is newly listed. One already decided on stays decided.
async fn note_new(
    pool: &PgPool,
    google_calendar_id: Uuid,
    event: &Event,
    zone: &str,
) -> Result<bool, sqlx::Error> {
    let mut tx = audit::begin(pool, None, &meta()).await?;
    if event.deleted() || event.repeats() || !event::is_new_shoot(&event.summary) {
        // Deleted or retitled before anyone decided: no longer on offer.
        sqlx::query!(
            "UPDATE google_finds SET decided_at = now()
              WHERE google_calendar_id = $1 AND event_id = $2 AND decided_at IS NULL",
            google_calendar_id,
            event.id
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        return Ok(false);
    }
    // One the app made and has since taken off is not new.
    let ours = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM google_events
                           WHERE google_calendar_id = $1 AND event_id = $2) AS "ours!""#,
        google_calendar_id,
        event.id
    )
    .fetch_one(&mut *tx)
    .await?;
    let Some((starts_at, ends_at)) = times(&mut tx, event, zone).await? else {
        return Ok(false);
    };
    if ours || ends_at < starts_at {
        return Ok(false);
    }
    let video = guess_video(&mut tx, google_calendar_id, &event.summary).await?;
    let name: String = event.summary.trim().chars().take(200).collect();
    let new = sqlx::query_scalar!(
        r#"INSERT INTO google_finds (google_calendar_id, event_id, etag, name, starts_at, ends_at,
                                     location, notes, video_id)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
           ON CONFLICT (google_calendar_id, event_id) DO UPDATE
              SET etag = excluded.etag, name = excluded.name, starts_at = excluded.starts_at,
                  ends_at = excluded.ends_at, location = excluded.location,
                  notes = excluded.notes, video_id = excluded.video_id
            WHERE google_finds.decided_at IS NULL
           RETURNING xmax = 0 AS "new!""#,
        google_calendar_id,
        event.id,
        event.etag,
        name,
        starts_at,
        ends_at,
        event.location.trim(),
        event::notes_in(&event.description),
        video
    )
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(new.unwrap_or(false))
}

/// The live video, on a calendar whose shoots go to this Google calendar, that the title names
/// best; None when nothing fits or two fit as well.
async fn guess_video(
    conn: &mut PgConnection,
    google_calendar_id: Uuid,
    title: &str,
) -> Result<Option<Uuid>, sqlx::Error> {
    let videos = sqlx::query!(
        "SELECT v.pkid, v.working_title, v.episode_number, s.title AS series
           FROM videos v
           JOIN series s ON s.pkid = v.series_id AND s.archived_at IS NULL
           JOIN calendars c ON c.pkid = v.calendar_id AND c.archived_at IS NULL
           JOIN google_entry_groups k ON k.code = 'shoots'
           JOIN google_routes r ON r.calendar_id = v.calendar_id AND r.group_id = k.pkid
                               AND r.google_calendar_id = $1 AND r.archived_at IS NULL
          WHERE v.archived_at IS NULL",
        google_calendar_id
    )
    .fetch_all(conn)
    .await?;
    let mut best = (0, None);
    for v in videos {
        let video = Video {
            title: &v.working_title,
            series: &v.series,
            episode: v.episode_number,
        };
        let fits = event::names_video(title, &video);
        if fits > best.0 {
            best = (fits, Some(v.pkid));
        } else if fits == best.0 {
            best.1 = None;
        }
    }
    Ok(best.1)
}

/// Makes the new appointment's event the one already in Google, so there are never two. The
/// next push gives it the app's title and footer.
pub(super) async fn adopt(
    conn: &mut PgConnection,
    find: Uuid,
    appointment: Uuid,
) -> Result<(), sqlx::Error> {
    let row = sqlx::query!(
        "SELECT f.name, f.starts_at, f.ends_at, f.location, f.notes FROM google_finds f
          WHERE f.pkid = $1",
        find
    )
    .fetch_one(&mut *conn)
    .await?;
    let google = Body {
        summary: row.name,
        starts_at: row.starts_at,
        ends_at: row.ends_at,
        location: row.location,
        description: row.notes,
        busy: false,
    };
    sqlx::query!(
        "INSERT INTO google_events (google_calendar_id, address, event_id, calendar_id, kind,
                                    appointment_id, etag, google)
         SELECT f.google_calendar_id, g.address, f.event_id, a.calendar_id, 'appointment', a.pkid,
                f.etag, $3
           FROM google_finds f
           JOIN google_calendars g ON g.pkid = f.google_calendar_id
           JOIN appointments a ON a.pkid = $2
          WHERE f.pkid = $1",
        find,
        appointment,
        json!(google)
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "UPDATE google_finds SET decided_at = now(), appointment_id = $2 WHERE pkid = $1",
        find,
        appointment
    )
    .execute(conn)
    .await?;
    Ok(())
}
