//! Cadence slots (CLAUDE.md rule 10). A series' cadence is a cycle with release times in it,
//! counted on its primary channel's clock from one fixed origin (Monday 1 January 2001 00:00).
//! Laying out slots gives each a clock time (`videos.release_local`), so 10:00 stays 10:00
//! when the clocks change; `local_to_utc` turns it into a moment. These run against a real
//! Postgres with the real zone rules.
//!
//! In 2026 Toronto springs forward on 8 March (02:00 -> 03:00) and falls back on 1 November
//! (02:00 -> 01:00). London falls back on 25 October.

mod common;

use chrono::{DateTime, NaiveDateTime, Utc};
use common::*;
use media_calendar_manager::library::{copy, wizard};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

fn utc(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text)
        .unwrap()
        .with_timezone(&Utc)
}

fn local(text: &str) -> NaiveDateTime {
    NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M").unwrap()
}

struct Show {
    calendar: Uuid,
    primary: Uuid,
    series: Uuid,
    template: Uuid,
}

/// A calendar with a Toronto primary channel (no upload lead), a series on it and a bare
/// video template.
async fn toronto(conn: &mut PgConnection) -> Show {
    let calendar = add_calendar(conn, "Main").await;
    let primary = add_channel(conn, calendar, "YouTube", "America/Toronto", "0", None)
        .await
        .unwrap();
    let series = add_series(conn, primary, "Weekly").await.unwrap();
    let template = add_video_template(conn, calendar, "Episode").await;
    Show {
        calendar,
        primary,
        series,
        template,
    }
}

/// Gives the show's series `cycle` with a time at each of `examples`, and lays out `n` slots
/// from the first example.
async fn lay_out(
    conn: &mut PgConnection,
    show: &Show,
    cycle: &str,
    examples: &[&str],
    n: i32,
) -> Vec<Uuid> {
    let times: Vec<NaiveDateTime> = examples.iter().map(|t| local(t)).collect();
    copy::set_cadence(conn, show.series, cycle, &times)
        .await
        .unwrap();
    let from = *times.iter().min().unwrap();
    copy::add_slots(conn, show.series, show.template, n, from)
        .await
        .unwrap()
}

/// (episode_number, working_title, release_local as 'YYYY-MM-DD HH:MM', release_at) of each
/// video, in release order.
async fn slots(
    conn: &mut PgConnection,
    videos: &[Uuid],
) -> Vec<(i32, String, String, DateTime<Utc>)> {
    sqlx::query!(
        r#"SELECT episode_number AS "n!", working_title AS "title!",
                  to_char(release_local, 'YYYY-MM-DD HH24:MI') AS "clock!",
                  release_at AS "at!"
             FROM planned_videos WHERE pkid = ANY($1) ORDER BY release_local"#,
        videos
    )
    .fetch_all(conn)
    .await
    .unwrap()
    .into_iter()
    .map(|r| (r.n, r.title, r.clock, r.at))
    .collect()
}

fn clocks(rows: &[(i32, String, String, DateTime<Utc>)]) -> Vec<&str> {
    rows.iter().map(|r| r.2.as_str()).collect()
}

// ===== The cycle =====

async fn cycle_start(conn: &mut PgConnection, at: &str, cycle: &str) -> String {
    sqlx::query_scalar!(
        r#"SELECT to_char(cadence_cycle_start($1::text::timestamp, $2::text::interval),
                          'YYYY-MM-DD HH24:MI') AS "s!""#,
        at,
        cycle
    )
    .fetch_one(conn)
    .await
    .unwrap()
}

#[sqlx::test]
async fn cycles_count_from_monday_1_january_2001(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let c = &mut *conn;
    // A week starts on Monday; a fortnight on every other Monday; a month on the 1st.
    assert_eq!(
        cycle_start(c, "2026-11-05 10:00", "7 days").await,
        "2026-11-02 00:00"
    );
    assert_eq!(
        cycle_start(c, "2026-11-05 10:00", "14 days").await,
        "2026-11-02 00:00"
    );
    assert_eq!(
        cycle_start(c, "2026-11-12 10:00", "14 days").await,
        "2026-11-02 00:00"
    );
    assert_eq!(
        cycle_start(c, "2026-11-16 00:00", "14 days").await,
        "2026-11-16 00:00"
    );
    assert_eq!(
        cycle_start(c, "2026-02-28 23:59", "1 month").await,
        "2026-02-01 00:00"
    );
    // Before the origin too.
    assert_eq!(
        cycle_start(c, "1999-12-31 10:00", "7 days").await,
        "1999-12-27 00:00"
    );
}

// ===== Daylight saving =====

#[sqlx::test]
async fn weekly_slots_keep_their_clock_time_when_the_clocks_fall_back(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let show = toronto(&mut tx).await;
    let videos = lay_out(&mut tx, &show, "7 days", &["2026-10-20 10:00"], 3).await;
    let rows = slots(&mut tx, &videos).await;
    assert_eq!(
        clocks(&rows),
        ["2026-10-20 10:00", "2026-10-27 10:00", "2026-11-03 10:00"]
    );
    // 10:00 EDT, then 10:00 EST: an hour later in UTC once the clocks change.
    assert_eq!(rows[1].3, utc("2026-10-27T14:00:00Z"));
    assert_eq!(rows[2].3, utc("2026-11-03T15:00:00Z"));
}

#[sqlx::test]
async fn weekly_slots_keep_their_clock_time_when_the_clocks_spring_forward(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let show = toronto(&mut tx).await;
    let videos = lay_out(&mut tx, &show, "7 days", &["2026-03-03 10:00"], 2).await;
    let rows = slots(&mut tx, &videos).await;
    assert_eq!(rows[0].3, utc("2026-03-03T15:00:00Z"));
    assert_eq!(rows[1].3, utc("2026-03-10T14:00:00Z"));
}

#[sqlx::test]
async fn a_slot_at_a_clock_time_that_never_happens_uses_the_offset_from_before_the_jump(
    pool: PgPool,
) {
    let mut tx = audit_tx(&pool).await;
    let show = toronto(&mut tx).await;
    // Sundays at 02:30: on 8 March that clock time is skipped.
    let videos = lay_out(&mut tx, &show, "7 days", &["2026-03-01 02:30"], 3).await;
    let rows = slots(&mut tx, &videos).await;
    assert_eq!(
        clocks(&rows),
        ["2026-03-01 02:30", "2026-03-08 02:30", "2026-03-15 02:30"]
    );
    assert_eq!(rows[0].3, utc("2026-03-01T07:30:00Z"));
    assert_eq!(rows[1].3, utc("2026-03-08T07:30:00Z")); // 03:30 EDT
    assert_eq!(rows[2].3, utc("2026-03-15T06:30:00Z"));
}

#[sqlx::test]
async fn a_slot_at_a_clock_time_that_happens_twice_is_the_first_of_the_two(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let show = toronto(&mut tx).await;
    // Sundays at 01:30: on 1 November that clock time happens in EDT, then again in EST.
    let videos = lay_out(&mut tx, &show, "7 days", &["2026-10-25 01:30"], 3).await;
    let rows = slots(&mut tx, &videos).await;
    assert_eq!(rows[0].3, utc("2026-10-25T05:30:00Z"));
    assert_eq!(rows[1].3, utc("2026-11-01T05:30:00Z")); // the EDT one
    assert_eq!(rows[2].3, utc("2026-11-08T06:30:00Z"));
}

// ===== Cadence shapes =====

#[sqlx::test]
async fn two_times_a_week_alternate_and_number_on(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let show = toronto(&mut tx).await;
    // Tuesdays and Thursdays at 10:00, starting Thursday 22 October.
    let videos = lay_out(
        &mut tx,
        &show,
        "7 days",
        &["2026-10-27 10:00", "2026-10-22 10:00"],
        5,
    )
    .await;
    let rows = slots(&mut tx, &videos).await;
    assert_eq!(
        clocks(&rows),
        [
            "2026-10-22 10:00",
            "2026-10-27 10:00",
            "2026-10-29 10:00",
            "2026-11-03 10:00",
            "2026-11-05 10:00"
        ]
    );
    let numbers: Vec<i32> = rows.iter().map(|r| r.0).collect();
    assert_eq!(numbers, [1, 2, 3, 4, 5]);
    assert_eq!(rows[3].1, "Episode 4");
    let offsets = sqlx::query_scalar!(
        r#"SELECT t.offset_in_cycle::text AS "o!" FROM cadence_times t
             JOIN series_cadences c ON c.pkid = t.cadence_id
            WHERE c.series_id = $1 ORDER BY t.offset_in_cycle"#,
        show.series
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert_eq!(offsets, ["1 day 10:00:00", "3 days 10:00:00"]);
}

#[sqlx::test]
async fn every_other_friday_keeps_its_week(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let show = toronto(&mut tx).await;
    let videos = lay_out(&mut tx, &show, "14 days", &["2027-01-08 18:00"], 3).await;
    let rows = slots(&mut tx, &videos).await;
    assert_eq!(
        clocks(&rows),
        ["2027-01-08 18:00", "2027-01-22 18:00", "2027-02-05 18:00"]
    );
}

#[sqlx::test]
async fn a_monthly_cadence_releases_on_the_same_day_each_month(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let show = toronto(&mut tx).await;
    let videos = lay_out(&mut tx, &show, "1 month", &["2026-02-05 10:00"], 3).await;
    let rows = slots(&mut tx, &videos).await;
    assert_eq!(
        clocks(&rows),
        ["2026-02-05 10:00", "2026-03-05 10:00", "2026-04-05 10:00"]
    );
    assert_eq!(rows[1].3, utc("2026-03-05T15:00:00Z"));
    assert_eq!(rows[2].3, utc("2026-04-05T14:00:00Z"));
}

#[sqlx::test]
async fn a_monthly_time_after_the_28th_is_refused(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let show = toronto(&mut tx).await;
    assert_eq!(
        wizard::check_cadence(&mut tx, "1 month", &[local("2026-01-30 10:00")])
            .await
            .unwrap(),
        Some("In a monthly cycle, release times fall on days 1 to 28, so every month has them.")
    );
    let refused = copy::set_cadence(
        &mut tx,
        show.series,
        "1 month",
        &[local("2026-01-30 10:00")],
    )
    .await;
    assert!(refusal(refused).contains("cadence_times_in_every_month"));
}

#[sqlx::test]
async fn a_release_time_outside_its_cycle_is_refused(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let show = toronto(&mut tx).await;
    let cadence = copy::set_cadence(&mut tx, show.series, "7 days", &[local("2026-10-20 10:00")])
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let mut tx = audit_tx(&pool).await;
    let refused = sqlx::query!(
        "INSERT INTO cadence_times (calendar_id, cadence_id, cycle, offset_in_cycle)
         SELECT calendar_id, pkid, cycle, INTERVAL '8 days' FROM series_cadences WHERE pkid = $1",
        cadence
    )
    .execute(&mut *tx)
    .await;
    assert!(refusal(refused).contains("cadence_times_inside_cycle"));
    drop(tx);
    // Nor can the copy of the cycle disagree with the cadence's.
    let mut tx = audit_tx(&pool).await;
    let refused = sqlx::query!(
        "INSERT INTO cadence_times (calendar_id, cadence_id, cycle, offset_in_cycle)
         SELECT calendar_id, pkid, INTERVAL '14 days', INTERVAL '8 days'
           FROM series_cadences WHERE pkid = $1",
        cadence
    )
    .execute(&mut *tx)
    .await;
    assert!(refusal(refused).contains("cadence_times_of_cadence"));
}

#[sqlx::test]
async fn a_series_has_one_live_cadence(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let show = toronto(&mut tx).await;
    let first = copy::set_cadence(&mut tx, show.series, "7 days", &[local("2026-10-20 10:00")])
        .await
        .unwrap();
    copy::set_cadence(
        &mut tx,
        show.series,
        "14 days",
        &[local("2026-10-20 10:00")],
    )
    .await
    .unwrap();
    let archived = sqlx::query_scalar!(
        r#"SELECT archived_at IS NOT NULL AS "a!" FROM series_cadences WHERE pkid = $1"#,
        first
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert!(archived);
    let refused = sqlx::query!(
        "INSERT INTO series_cadences (calendar_id, series_id, cycle)
         VALUES ($1, $2, INTERVAL '7 days')",
        show.calendar,
        show.series
    )
    .execute(&mut *tx)
    .await;
    assert!(refusal(refused).contains("series_cadences_one_per_series"));
}

// ===== Later slots, a new cadence and a slipped run =====

#[sqlx::test]
async fn more_slots_follow_the_last_episode_and_a_new_cadence_moves_nothing(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let show = toronto(&mut tx).await;
    let first = lay_out(&mut tx, &show, "7 days", &["2030-01-01 10:00"], 2).await;
    // Change to Fridays: the two Tuesdays stay put; new slots are Fridays after them.
    copy::set_cadence(&mut tx, show.series, "7 days", &[local("2030-01-04 18:00")])
        .await
        .unwrap();
    let from = copy::next_slot_from(&mut tx, show.series).await.unwrap();
    let more = copy::add_slots(&mut tx, show.series, show.template, 2, from)
        .await
        .unwrap();
    let all: Vec<Uuid> = first.iter().chain(more.iter()).copied().collect();
    let rows = slots(&mut tx, &all).await;
    assert_eq!(
        clocks(&rows),
        [
            "2030-01-01 10:00",
            "2030-01-08 10:00",
            "2030-01-11 18:00",
            "2030-01-18 18:00"
        ]
    );
    let numbers: Vec<i32> = rows.iter().map(|r| r.0).collect();
    assert_eq!(numbers, [1, 2, 3, 4]);
}

#[sqlx::test]
async fn moving_this_and_later_episodes_keeps_their_clock_time(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let show = toronto(&mut tx).await;
    let videos = lay_out(&mut tx, &show, "7 days", &["2026-10-20 10:00"], 3).await;
    // The second and third slip a week, across the clock change; the first stays.
    let moved = wizard::shift_from(&mut tx, videos[1], "7 days")
        .await
        .unwrap();
    assert_eq!(moved, 2);
    let rows = slots(&mut tx, &videos).await;
    assert_eq!(
        clocks(&rows),
        ["2026-10-20 10:00", "2026-11-03 10:00", "2026-11-10 10:00"]
    );
    assert_eq!(rows[1].3, utc("2026-11-03T15:00:00Z"));
}

// ===== Followers, upload leads and zone changes =====

#[sqlx::test]
async fn a_slots_follower_delay_and_upload_lead_count_on_the_primarys_clock(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let show = toronto(&mut tx).await;
    let follower = add_channel(
        &mut tx,
        show.calendar,
        "Facebook",
        "Europe/London",
        "2 hours",
        Some((show.primary, "1 day")),
    )
    .await
    .unwrap();
    // Saturday 31 October 10:00 EDT; the follower goes out a day later, Sunday 10:00 EST.
    let videos = lay_out(&mut tx, &show, "7 days", &["2026-10-31 10:00"], 1).await;
    let row = sqlx::query!(
        r#"SELECT go_live_at AS "go!", upload_by AS "up!" FROM publication_times
            WHERE video_id = $1 AND channel_id = $2"#,
        videos[0],
        follower
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(row.go, utc("2026-11-01T15:00:00Z")); // 25 hours after the release
    assert_eq!(row.up, utc("2026-11-01T13:00:00Z"));
}

#[sqlx::test]
async fn slots_keep_their_clock_time_when_the_primary_channel_changes_zone(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let show = toronto(&mut tx).await;
    let first = lay_out(&mut tx, &show, "7 days", &["2030-10-15 10:00"], 1).await;
    sqlx::query!(
        "UPDATE channels SET time_zone_id = (SELECT pkid FROM time_zones WHERE code = 'Europe/London')
          WHERE pkid = $1",
        show.primary
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let from = copy::next_slot_from(&mut tx, show.series).await.unwrap();
    let more = copy::add_slots(&mut tx, show.series, show.template, 2, from)
        .await
        .unwrap();
    let all: Vec<Uuid> = first.iter().chain(more.iter()).copied().collect();
    let rows = slots(&mut tx, &all).await;
    // The cadence has no zone of its own: Tuesdays at 10:00 on whatever clock the channel keeps.
    assert_eq!(
        clocks(&rows),
        ["2030-10-15 10:00", "2030-10-22 10:00", "2030-10-29 10:00"]
    );
    assert_eq!(rows[0].3, utc("2030-10-15T09:00:00Z")); // 10:00 BST
    assert_eq!(rows[2].3, utc("2030-10-29T10:00:00Z")); // 10:00 GMT, after 27 October
}
