//! Google Calendar sync (docs/google-calendar.md). The app is in charge: its shoots, releases
//! and deadlines go to Google calendars within seconds of a change, and the calendars are read
//! back every so often, or when someone presses the button.
//!
//! - [`client`] signs in with the server's service account key and makes the API calls.
//! - [`event`] is what an entry looks like in Google, and reading it back.
//! - [`sync`] compares the two sides and moves the differences.
//! - [`screen`] is the Calendar sync page.

pub mod client;
pub mod event;
pub mod screen;
pub mod sync;

use std::{sync::Arc, time::Duration};

use sqlx::{postgres::PgListener, PgPool};
use tokio::{sync::Notify, time::Instant};
use uuid::Uuid;

pub use client::{Client, KEY_FILE_VAR};
pub use screen::{routes, PATH};

/// The Google account the app syncs with.
pub struct Google {
    client: Client,
    /// Only one push or pull at a time, so neither works from the other's half-done state.
    lock: tokio::sync::Mutex<()>,
}

impl Google {
    pub fn new(client: Client) -> Arc<Self> {
        Arc::new(Self {
            client,
            lock: tokio::sync::Mutex::new(()),
        })
    }

    /// From the server's environment; None when no key file is named there.
    pub fn from_env() -> Result<Option<Arc<Self>>, String> {
        Client::from_env()
            .transpose()
            .map(|client| client.map(Self::new))
            .map_err(|err| format!("{KEY_FILE_VAR}: {err}"))
    }

    /// The address a Google calendar is shared with.
    pub fn email(&self) -> &str {
        self.client.email()
    }
}

/// One edit often comes with others (a crew booked, a series moved): wait for this much quiet
/// before sending.
const SETTLE: Duration = Duration::from_secs(5);
/// How often to look whether a read is due, so a new setting works without a restart.
const TICK: Duration = Duration::from_secs(60);
/// Everything is compared at least this often: entries come into the year ahead as time passes.
const PUSH_AT_LEAST: Duration = Duration::from_secs(3600);

/// Keeps Google in step while the server runs. A failed send is tried again after 1, 2, 4…
/// minutes, up to an hour.
pub fn keep_in_step(pool: PgPool, google: Arc<Google>) {
    let changed = Arc::new(Notify::new());
    tokio::spawn(listen(pool.clone(), changed.clone()));
    tokio::spawn(async move {
        let mut next_push = Instant::now();
        let mut failures = 0;
        loop {
            let asked = tokio::select! {
                () = changed.notified() => {
                    tokio::time::sleep(SETTLE).await;
                    true
                }
                () = tokio::time::sleep_until(next_push.min(Instant::now() + TICK)) => false,
            };
            match due(&pool).await {
                Ok(which) if !which.is_empty() => match sync::pull(&pool, &google, &which).await {
                    Ok(done) => tracing::info!(
                        read = done.read,
                        changed = done.changed,
                        waiting = done.waiting,
                        failed = done.failed.len(),
                        "Google calendars read"
                    ),
                    Err(err) => tracing::warn!("reading Google calendars failed: {err:?}"),
                },
                Ok(_) => {}
                Err(err) => tracing::warn!("reading Google calendars failed: {err:?}"),
            }
            // While Google is failing, changes wait for the next try instead of adding to it.
            if Instant::now() < next_push && (!asked || failures > 0) {
                continue;
            }
            let wait = match sync::push(&pool, &google).await {
                Ok(true) => {
                    failures = 0;
                    PUSH_AT_LEAST
                }
                result => {
                    if let Err(err) = result {
                        tracing::warn!("sending to Google calendars failed: {err:?}");
                    }
                    failures += 1;
                    (TICK * 2u32.pow((failures - 1).min(6))).min(PUSH_AT_LEAST)
                }
            };
            next_push = Instant::now() + wait;
        }
    });
}

/// Passes on the database's word that something changed (`announce_change`, on the audit log).
async fn listen(pool: PgPool, changed: Arc<Notify>) {
    loop {
        let listening = async {
            let mut listener = PgListener::connect_with(&pool).await?;
            listener.listen("mcm_changed").await?;
            loop {
                // None is a lost connection, now back: something may have been missed.
                listener.try_recv().await?;
                changed.notify_one();
            }
        };
        let result: Result<(), sqlx::Error> = listening.await;
        if let Err(err) = result {
            tracing::warn!("waiting for changes to send to Google failed: {err:?}");
        }
        tokio::time::sleep(TICK).await;
    }
}

/// The Google calendars in use whose next read is due.
async fn due(pool: &PgPool) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar!(
        "SELECT g.pkid FROM google_calendars g, app_settings s
          WHERE g.archived_at IS NULL AND s.google_pull_minutes IS NOT NULL
            AND EXISTS (SELECT 1 FROM google_routes r
                         WHERE r.google_calendar_id = g.pkid AND r.archived_at IS NULL)
            AND (g.last_tried_at IS NULL
                 OR g.last_tried_at + make_interval(mins => s.google_pull_minutes) <= now())"
    )
    .fetch_all(pool)
    .await
}
