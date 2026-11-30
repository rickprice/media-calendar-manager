//! Release times (CLAUDE.md rule 10). A video stores one plan date, its release: a clock time on
//! its series' primary channel. Everything else is worked out in Postgres: the release in UTC
//! (`local_to_utc`), each publication's go-live and upload deadline (`publication_times`), the
//! finish (`planned_videos`) and the calendar's dates (`calendar_entries`). These run against a
//! real Postgres with the real zone rules.
//!
//! The dates used: in 2026 Toronto springs forward on 8 March (02:00 -> 03:00) and falls back on
//! 1 November (02:00 -> 01:00); Sydney falls back on 5 April and springs forward on 4 October.

mod common;

use chrono::{DateTime, Utc};
use common::*;
use media_calendar_manager::planning::publications;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

fn utc(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text)
        .unwrap()
        .with_timezone(&Utc)
}

async fn to_utc(conn: &mut PgConnection, local: &str, zone: &str) -> DateTime<Utc> {
    sqlx::query_scalar!(
        r#"SELECT local_to_utc($1::text::timestamp, $2) AS "at!""#,
        local,
        zone
    )
    .fetch_one(conn)
    .await
    .unwrap()
}

/// (release_at, finish_at) of a video.
async fn planned(conn: &mut PgConnection, video: Uuid) -> (DateTime<Utc>, DateTime<Utc>) {
    let row = sqlx::query!(
        r#"SELECT release_at AS "release_at!", finish_at AS "finish_at!"
             FROM planned_videos WHERE pkid = $1"#,
        video
    )
    .fetch_one(conn)
    .await
    .unwrap();
    (row.release_at, row.finish_at)
}

/// (go_live_at, upload_by) of a video on a channel.
async fn on_channel(
    conn: &mut PgConnection,
    video: Uuid,
    channel: Uuid,
) -> (DateTime<Utc>, DateTime<Utc>) {
    let row = sqlx::query!(
        r#"SELECT go_live_at AS "go_live_at!", upload_by AS "upload_by!"
             FROM publication_times WHERE video_id = $1 AND channel_id = $2"#,
        video,
        channel
    )
    .fetch_one(conn)
    .await
    .unwrap();
    (row.go_live_at, row.upload_by)
}

/// A calendar with a Toronto primary channel (no upload lead) and a series on it.
async fn toronto(conn: &mut PgConnection) -> (Uuid, Uuid, Uuid) {
    let calendar = add_calendar(conn, "Main").await;
    let primary = add_channel(conn, calendar, "YouTube", "America/Toronto", "0", None)
        .await
        .unwrap();
    let series = add_series(conn, primary, "Weekly").await.unwrap();
    (calendar, primary, series)
}

// ===== Clock time to UTC =====

#[sqlx::test]
async fn an_ordinary_clock_time_uses_the_offset_of_that_day(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    assert_eq!(
        to_utc(&mut conn, "2026-01-15 10:00", "America/Toronto").await,
        utc("2026-01-15T15:00:00Z")
    );
    assert_eq!(
        to_utc(&mut conn, "2026-07-15 10:00", "America/Toronto").await,
        utc("2026-07-15T14:00:00Z")
    );
    assert_eq!(
        to_utc(&mut conn, "2026-07-15 10:00", "UTC").await,
        utc("2026-07-15T10:00:00Z")
    );
}

#[sqlx::test]
async fn a_clock_time_that_never_happens_uses_the_offset_from_before_the_jump(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    // 02:30 is skipped in Toronto on 8 March: read at EST (-5), it is 03:30 EDT.
    assert_eq!(
        to_utc(&mut conn, "2026-03-08 02:30", "America/Toronto").await,
        utc("2026-03-08T07:30:00Z")
    );
    // Sydney skips 02:30 on 4 October: read at AEST (+10), it is 03:30 AEDT.
    assert_eq!(
        to_utc(&mut conn, "2026-10-04 02:30", "Australia/Sydney").await,
        utc("2026-10-03T16:30:00Z")
    );
}

#[sqlx::test]
async fn a_clock_time_that_happens_twice_is_the_first_of_the_two(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    // 01:30 happens twice in Toronto on 1 November; the first is EDT (-4).
    assert_eq!(
        to_utc(&mut conn, "2026-11-01 01:30", "America/Toronto").await,
        utc("2026-11-01T05:30:00Z")
    );
    // Just outside the repeated hour nothing is ambiguous.
    assert_eq!(
        to_utc(&mut conn, "2026-11-01 00:30", "America/Toronto").await,
        utc("2026-11-01T04:30:00Z")
    );
    assert_eq!(
        to_utc(&mut conn, "2026-11-01 02:30", "America/Toronto").await,
        utc("2026-11-01T07:30:00Z")
    );
    // Sydney repeats 02:30 on 5 April; the first is AEDT (+11).
    assert_eq!(
        to_utc(&mut conn, "2026-04-05 02:30", "Australia/Sydney").await,
        utc("2026-04-04T15:30:00Z")
    );
    // Lord Howe Island moves its clocks by 30 minutes; 01:45 happens twice, first at +11.
    assert_eq!(
        to_utc(&mut conn, "2026-04-05 01:45", "Australia/Lord_Howe").await,
        utc("2026-04-04T14:45:00Z")
    );
}

// ===== A release on each side of a clock change =====

#[sqlx::test]
async fn a_release_keeps_its_clock_time_on_both_sides_of_a_clock_change(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (_, _, series) = toronto(&mut tx).await;
    let before = add_video(&mut tx, series, "Before", "2026-03-07 10:00").await;
    let after = add_video(&mut tx, series, "After", "2026-03-09 10:00").await;
    let autumn_before = add_video(&mut tx, series, "Autumn before", "2026-10-31 10:00").await;
    let autumn_after = add_video(&mut tx, series, "Autumn after", "2026-11-02 10:00").await;

    // 10:00 EST is 15:00 UTC; 10:00 EDT is 14:00 UTC.
    assert_eq!(
        planned(&mut tx, before).await.0,
        utc("2026-03-07T15:00:00Z")
    );
    assert_eq!(planned(&mut tx, after).await.0, utc("2026-03-09T14:00:00Z"));
    assert_eq!(
        planned(&mut tx, autumn_before).await.0,
        utc("2026-10-31T14:00:00Z")
    );
    assert_eq!(
        planned(&mut tx, autumn_after).await.0,
        utc("2026-11-02T15:00:00Z")
    );
    // With no upload lead and no followers, the finish is the release.
    assert_eq!(planned(&mut tx, after).await.1, utc("2026-03-09T14:00:00Z"));
}

#[sqlx::test]
async fn a_release_in_a_skipped_or_repeated_hour_follows_the_same_rules(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (_, _, series) = toronto(&mut tx).await;
    let skipped = add_video(&mut tx, series, "Skipped", "2026-03-08 02:30").await;
    let twice = add_video(&mut tx, series, "Twice", "2026-11-01 01:30").await;
    assert_eq!(
        planned(&mut tx, skipped).await.0,
        utc("2026-03-08T07:30:00Z")
    );
    assert_eq!(planned(&mut tx, twice).await.0, utc("2026-11-01T05:30:00Z"));
}

// ===== Follower delays =====

#[sqlx::test]
async fn a_zero_delay_follower_goes_live_with_its_primary(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (calendar, primary, series) = toronto(&mut tx).await;
    let facebook = add_channel(
        &mut tx,
        calendar,
        "Facebook",
        "America/Toronto",
        "0",
        Some((primary, "0")),
    )
    .await
    .unwrap();
    let video = add_video(&mut tx, series, "Ep 1", "2026-05-05 10:00").await;
    assert_eq!(
        on_channel(&mut tx, video, facebook).await.0,
        on_channel(&mut tx, video, primary).await.0
    );
}

#[sqlx::test]
async fn a_one_day_delay_keeps_the_clock_time_across_a_clock_change(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (calendar, primary, series) = toronto(&mut tx).await;
    let facebook = add_channel(
        &mut tx,
        calendar,
        "Facebook",
        "America/Toronto",
        "0",
        Some((primary, "1 day")),
    )
    .await
    .unwrap();
    let spring = add_video(&mut tx, series, "Spring", "2026-03-07 10:00").await;
    let autumn = add_video(&mut tx, series, "Autumn", "2026-10-31 10:00").await;

    // Saturday 10:00 EST to Sunday 10:00 EDT: 23 hours.
    let (live, _) = on_channel(&mut tx, spring, facebook).await;
    assert_eq!(live, utc("2026-03-08T14:00:00Z"));
    assert_eq!(
        live - planned(&mut tx, spring).await.0,
        chrono::Duration::hours(23)
    );
    // Saturday 10:00 EDT to Sunday 10:00 EST: 25 hours.
    let (live, _) = on_channel(&mut tx, autumn, facebook).await;
    assert_eq!(live, utc("2026-11-01T15:00:00Z"));
    assert_eq!(
        live - planned(&mut tx, autumn).await.0,
        chrono::Duration::hours(25)
    );
}

#[sqlx::test]
async fn delays_count_on_the_primarys_clock_not_the_followers(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (calendar, primary, series) = toronto(&mut tx).await;
    // A follower in London: its own zone plays no part in when it goes live.
    let london = add_channel(
        &mut tx,
        calendar,
        "UK",
        "Europe/London",
        "0",
        Some((primary, "1 day")),
    )
    .await
    .unwrap();
    // Toronto springs forward on 8 March, London only on 29 March.
    let video = add_video(&mut tx, series, "Ep", "2026-03-07 10:00").await;
    let (live, _) = on_channel(&mut tx, video, london).await;
    // 10:00 Toronto (EDT) on the 8th is 14:00 UTC, 14:00 in London: an hour off its usual 15:00.
    assert_eq!(live, utc("2026-03-08T14:00:00Z"));
}

#[sqlx::test]
async fn changing_a_followers_delay_moves_every_video_at_once(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (calendar, primary, series) = toronto(&mut tx).await;
    let facebook = add_channel(
        &mut tx,
        calendar,
        "Facebook",
        "America/Toronto",
        "0",
        Some((primary, "1 day")),
    )
    .await
    .unwrap();
    let one = add_video(&mut tx, series, "One", "2026-06-02 10:00").await;
    let two = add_video(&mut tx, series, "Two", "2026-06-09 10:00").await;
    sqlx::query!(
        "UPDATE channels SET follow_delay = '2 hours' WHERE pkid = $1",
        facebook
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        on_channel(&mut tx, one, facebook).await.0,
        utc("2026-06-02T16:00:00Z")
    );
    assert_eq!(
        on_channel(&mut tx, two, facebook).await.0,
        utc("2026-06-09T16:00:00Z")
    );
}

// ===== Upload leads and the finish =====

#[sqlx::test]
async fn an_upload_lead_counts_back_on_the_primarys_clock(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let calendar = add_calendar(&mut tx, "Main").await;
    let primary = add_channel(
        &mut tx,
        calendar,
        "YouTube",
        "America/Toronto",
        "2 days",
        None,
    )
    .await
    .unwrap();
    let series = add_series(&mut tx, primary, "Weekly").await.unwrap();
    // Released Monday 9 March 10:00 EDT; two days before on the clock is Saturday 10:00 EST.
    let video = add_video(&mut tx, series, "Ep", "2026-03-09 10:00").await;
    let (live, upload_by) = on_channel(&mut tx, video, primary).await;
    assert_eq!(live, utc("2026-03-09T14:00:00Z"));
    assert_eq!(upload_by, utc("2026-03-07T15:00:00Z"));
    assert_eq!(live - upload_by, chrono::Duration::hours(47));
    // The finish is that upload deadline.
    assert_eq!(planned(&mut tx, video).await.1, upload_by);
}

#[sqlx::test]
async fn the_finish_is_the_earliest_upload_deadline_over_the_live_channels(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (calendar, primary, series) = toronto(&mut tx).await;
    // Goes live a day later but needs the video three days before that: the earliest deadline.
    let facebook = add_channel(
        &mut tx,
        calendar,
        "Facebook",
        "America/Toronto",
        "3 days",
        Some((primary, "1 day")),
    )
    .await
    .unwrap();
    let video = add_video(&mut tx, series, "Ep", "2026-06-10 10:00").await;
    let (live, upload_by) = on_channel(&mut tx, video, facebook).await;
    assert_eq!(live, utc("2026-06-11T14:00:00Z"));
    assert_eq!(upload_by, utc("2026-06-08T14:00:00Z"));
    assert_eq!(planned(&mut tx, video).await.1, upload_by);

    // An archived follower no longer counts, so the finish is the primary's again.
    sqlx::query!(
        "UPDATE channels SET archived_at = now() WHERE pkid = $1",
        facebook
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    assert_eq!(planned(&mut tx, video).await.1, utc("2026-06-10T14:00:00Z"));
}

// ===== Moving the release, and zone changes =====

/// A video's finish and milestone dates, as the calendar shows them.
async fn finish_and_milestone(
    conn: &mut PgConnection,
    video: Uuid,
) -> Vec<(String, DateTime<Utc>)> {
    sqlx::query!(
        r#"SELECT kind AS "kind!", due_at AS "due_at!" FROM calendar_entries
            WHERE video_id = $1 AND kind IN ('finish', 'milestone')
            ORDER BY kind"#,
        video
    )
    .fetch_all(conn)
    .await
    .unwrap()
    .into_iter()
    .map(|r| (r.kind, r.due_at))
    .collect()
}

#[sqlx::test]
async fn moving_the_release_moves_everything_counted_from_it(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (_, _, series) = toronto(&mut tx).await;
    let video = add_video(&mut tx, series, "Ep", "2026-06-10 10:00").await;
    sqlx::query!(
        "INSERT INTO milestones (calendar_id, video_id, name, before_finish)
         SELECT calendar_id, pkid, 'Script locked', '10 days' FROM videos WHERE pkid = $1",
        video
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        finish_and_milestone(&mut tx, video).await,
        vec![
            ("finish".to_string(), utc("2026-06-10T14:00:00Z")),
            ("milestone".to_string(), utc("2026-05-31T14:00:00Z")),
        ]
    );
    sqlx::query!(
        "UPDATE videos SET release_local = '2026-06-17 10:00' WHERE pkid = $1",
        video
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        finish_and_milestone(&mut tx, video).await,
        vec![
            ("finish".to_string(), utc("2026-06-17T14:00:00Z")),
            ("milestone".to_string(), utc("2026-06-07T14:00:00Z")),
        ]
    );
}

#[sqlx::test]
async fn milestones_and_stage_deadlines_count_back_on_the_primarys_clock(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (_, _, series) = toronto(&mut tx).await;
    // Released Tuesday 10 March 10:00 EDT; 10 days before on the clock is 28 February 10:00 EST.
    let video = add_video(&mut tx, series, "Ep", "2026-03-10 10:00").await;
    sqlx::query!(
        "INSERT INTO milestones (calendar_id, video_id, name, before_finish)
         SELECT calendar_id, pkid, 'Script locked', '10 days' FROM videos WHERE pkid = $1",
        video
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        finish_and_milestone(&mut tx, video).await,
        vec![
            ("finish".to_string(), utc("2026-03-10T14:00:00Z")),
            ("milestone".to_string(), utc("2026-02-28T15:00:00Z")),
        ]
    );
    // The Standard workflow's Pitch stage is due 28 days before: 10 February 10:00 EST.
    let pitch = sqlx::query_scalar!(
        r#"SELECT due_at AS "due_at!" FROM calendar_entries
            WHERE video_id = $1 AND kind = 'stage' AND label = 'Pitch'"#,
        video
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(pitch, utc("2026-02-10T15:00:00Z"));
}

#[sqlx::test]
async fn changing_the_primarys_zone_keeps_the_clock_time(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (_, primary, series) = toronto(&mut tx).await;
    let video = add_video(&mut tx, series, "Ep", "2026-06-10 10:00").await;
    assert_eq!(planned(&mut tx, video).await.0, utc("2026-06-10T14:00:00Z"));
    sqlx::query!(
        "UPDATE channels SET time_zone_id = (SELECT pkid FROM time_zones WHERE code = 'America/Vancouver')
          WHERE pkid = $1",
        primary
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    // Still 10:00, now Pacific: three hours later in UTC, with nothing stored changed.
    assert_eq!(planned(&mut tx, video).await.0, utc("2026-06-10T17:00:00Z"));
    let stored = sqlx::query_scalar!(
        "SELECT release_local::text FROM videos WHERE pkid = $1",
        video
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(stored.as_deref(), Some("2026-06-10 10:00:00"));
}

/// What the Series screen does to move a series to another primary channel.
async fn move_series(
    conn: &mut PgConnection,
    series: Uuid,
    primary: Uuid,
) -> Result<(), sqlx::Error> {
    let videos = sqlx::query_scalar!("SELECT pkid FROM videos WHERE series_id = $1", series)
        .fetch_all(&mut *conn)
        .await?;
    publications::clear_for_move(&mut *conn, &videos, Some(primary)).await?;
    sqlx::query!(
        "UPDATE series SET primary_channel_id = $2 WHERE pkid = $1",
        series,
        primary
    )
    .execute(&mut *conn)
    .await?;
    publications::add_drafts(conn, &videos).await?;
    Ok(())
}

/// The channels a video has live publications on, by name.
async fn published_on(conn: &mut PgConnection, video: Uuid) -> Vec<String> {
    sqlx::query_scalar!(
        r#"SELECT channel AS "channel!" FROM publication_times WHERE video_id = $1 ORDER BY channel"#,
        video
    )
    .fetch_all(conn)
    .await
    .unwrap()
}

#[sqlx::test]
async fn moving_a_series_to_another_primary_carries_its_videos(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (calendar, _, series) = toronto(&mut tx).await;
    let pacific = add_channel(&mut tx, calendar, "West", "America/Vancouver", "0", None)
        .await
        .unwrap();
    let video = add_video(&mut tx, series, "Ep", "2026-06-10 10:00").await;
    assert_eq!(published_on(&mut tx, video).await, vec!["YouTube"]);
    move_series(&mut tx, series, pacific).await.unwrap();
    let copy = sqlx::query_scalar!(
        "SELECT primary_channel_id FROM videos WHERE pkid = $1",
        video
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(copy, pacific);
    assert_eq!(planned(&mut tx, video).await.0, utc("2026-06-10T17:00:00Z"));
    // Its Draft on the old primary gave way to one on the new.
    assert_eq!(published_on(&mut tx, video).await, vec!["West"]);
    let archived = sqlx::query_scalar!(
        "SELECT count(*) FROM publications WHERE video_id = $1 AND archived_at IS NOT NULL",
        video
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(archived, Some(1));
}

#[sqlx::test]
async fn a_series_with_a_video_already_uploaded_cannot_move_to_another_primary(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (calendar, primary, series) = toronto(&mut tx).await;
    let pacific = add_channel(&mut tx, calendar, "West", "America/Vancouver", "0", None)
        .await
        .unwrap();
    let video = add_video(&mut tx, series, "Ep", "2026-06-10 10:00").await;
    let on_youtube = publication(&mut tx, video, primary).await;
    move_to(&mut tx, "publications", on_youtube, "scheduled")
        .await
        .unwrap();
    let refused = refusal(move_series(&mut tx, series, pacific).await);
    assert!(refused.contains("publications_in_video_group"), "{refused}");
}

/// Postgres's zone rules can't be swapped inside a test, so this checks what makes a rule
/// change safe: no release moment is stored, only the clock time, so new rules apply to every
/// release on the next read.
#[sqlx::test]
async fn no_release_moment_is_stored_so_new_zone_rules_apply_on_the_next_read(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let columns = sqlx::query!(
        r#"SELECT column_name AS "name!", data_type AS "kind!" FROM information_schema.columns
            WHERE table_name = 'videos' AND data_type LIKE 'timestamp%'
            ORDER BY column_name"#
    )
    .fetch_all(&mut *conn)
    .await
    .unwrap();
    let columns: Vec<(String, String)> = columns.into_iter().map(|c| (c.name, c.kind)).collect();
    assert_eq!(
        columns,
        vec![
            (
                "archived_at".to_string(),
                "timestamp with time zone".to_string()
            ),
            (
                "created_at".to_string(),
                "timestamp with time zone".to_string()
            ),
            (
                "release_local".to_string(),
                "timestamp without time zone".to_string()
            ),
        ]
    );
    let channel_times = sqlx::query_scalar!(
        "SELECT count(*) FROM information_schema.columns
          WHERE table_name IN ('channels', 'series', 'milestones', 'publications')
            AND data_type LIKE 'timestamp%'
            AND column_name NOT IN ('created_at', 'archived_at', 'done_at', 'published_at')"
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    assert_eq!(channel_times, Some(0));
}

// ===== Refusals =====

#[sqlx::test]
async fn a_follower_cannot_be_followed(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (calendar, primary, _) = toronto(&mut tx).await;
    let follower = add_channel(
        &mut tx,
        calendar,
        "Facebook",
        "America/Toronto",
        "0",
        Some((primary, "1 day")),
    )
    .await
    .unwrap();
    let refused = refusal(
        add_channel(
            &mut tx,
            calendar,
            "Chain",
            "America/Toronto",
            "0",
            Some((follower, "1 day")),
        )
        .await,
    );
    assert!(refused.contains("channels_follows_a_primary"), "{refused}");
}

#[sqlx::test]
async fn a_primary_with_followers_or_series_cannot_become_a_follower(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (calendar, primary, _) = toronto(&mut tx).await;
    let other = add_channel(&mut tx, calendar, "Other", "America/Toronto", "0", None)
        .await
        .unwrap();
    let mut sp = sqlx::Connection::begin(&mut *tx).await.unwrap();
    let refused = refusal(
        sqlx::query!(
            "UPDATE channels SET follows_channel_id = $2, follow_delay = '0' WHERE pkid = $1",
            primary,
            other
        )
        .execute(&mut *sp)
        .await,
    );
    assert!(refused.contains("series_on_a_primary"), "{refused}");
    sp.rollback().await.unwrap();

    // With a follower (and no series) the follower's own key refuses it.
    let lonely = add_channel(&mut tx, calendar, "Lonely", "America/Toronto", "0", None)
        .await
        .unwrap();
    add_channel(
        &mut tx,
        calendar,
        "Lonely FB",
        "America/Toronto",
        "0",
        Some((lonely, "0")),
    )
    .await
    .unwrap();
    let refused = refusal(
        sqlx::query!(
            "UPDATE channels SET follows_channel_id = $2, follow_delay = '0' WHERE pkid = $1",
            lonely,
            other
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(refused.contains("channels_follows_a_primary"), "{refused}");
}

#[sqlx::test]
async fn a_follower_follows_a_primary_on_its_own_calendar(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (_, primary, _) = toronto(&mut tx).await;
    let elsewhere = add_calendar(&mut tx, "Client").await;
    let refused = refusal(
        add_channel(
            &mut tx,
            elsewhere,
            "Facebook",
            "America/Toronto",
            "0",
            Some((primary, "0")),
        )
        .await,
    );
    assert!(refused.contains("channels_follows_a_primary"), "{refused}");
}

#[sqlx::test]
async fn a_series_releases_on_a_primary_only(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (calendar, primary, _) = toronto(&mut tx).await;
    let follower = add_channel(
        &mut tx,
        calendar,
        "Facebook",
        "America/Toronto",
        "0",
        Some((primary, "0")),
    )
    .await
    .unwrap();
    let refused = refusal(add_series(&mut tx, follower, "On a follower").await);
    assert!(refused.contains("series_on_a_primary"), "{refused}");
}

#[sqlx::test]
async fn delays_and_leads_are_never_negative_and_only_followers_have_delays(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (calendar, primary, _) = toronto(&mut tx).await;
    let mut sp = sqlx::Connection::begin(&mut *tx).await.unwrap();
    let refused = refusal(add_channel(&mut sp, calendar, "A", "UTC", "-1 hour", None).await);
    assert!(refused.contains("channels_upload_lead_ok"), "{refused}");
    sp.rollback().await.unwrap();
    let mut sp = sqlx::Connection::begin(&mut *tx).await.unwrap();
    let refused = refusal(
        add_channel(
            &mut sp,
            calendar,
            "B",
            "UTC",
            "0",
            Some((primary, "-1 day")),
        )
        .await,
    );
    assert!(refused.contains("channels_follow_delay_ok"), "{refused}");
    sp.rollback().await.unwrap();
    let refused = refusal(
        sqlx::query!(
            "UPDATE channels SET follow_delay = '1 day' WHERE pkid = $1",
            primary
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(refused.contains("channels_follower_has_delay"), "{refused}");
}

// ===== Publications: skips, leads and the group =====

/// The finish of a video.
async fn finish(conn: &mut PgConnection, video: Uuid) -> DateTime<Utc> {
    planned(conn, video).await.1
}

#[sqlx::test]
async fn skipping_a_channel_takes_it_out_of_the_finish(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (calendar, primary, series) = toronto(&mut tx).await;
    let facebook = add_channel(
        &mut tx,
        calendar,
        "Facebook",
        "America/Toronto",
        "3 days",
        Some((primary, "1 day")),
    )
    .await
    .unwrap();
    let video = add_video(&mut tx, series, "Ep", "2026-06-10 10:00").await;
    // Facebook needs it 3 days before going live a day later: 8 June, the finish.
    assert_eq!(finish(&mut tx, video).await, utc("2026-06-08T14:00:00Z"));

    let on_facebook = publication(&mut tx, video, facebook).await;
    move_to(&mut tx, "publications", on_facebook, "not_needed")
        .await
        .unwrap();
    // Skipped: only the primary is left, which needs it at the release.
    assert_eq!(finish(&mut tx, video).await, utc("2026-06-10T14:00:00Z"));
    let go_lives = sqlx::query_scalar!(
        r#"SELECT label AS "label!" FROM calendar_entries WHERE video_id = $1 AND kind = 'go_live'"#,
        video
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert_eq!(go_lives, vec!["YouTube"]);

    // Skipping the primary as well leaves nothing going out: the finish is the release.
    let on_youtube = publication(&mut tx, video, primary).await;
    move_to(&mut tx, "publications", on_youtube, "not_needed")
        .await
        .unwrap();
    assert_eq!(finish(&mut tx, video).await, utc("2026-06-10T14:00:00Z"));

    // Un-skipping Facebook brings its deadline back.
    move_to(&mut tx, "publications", on_facebook, "planned")
        .await
        .unwrap();
    assert_eq!(finish(&mut tx, video).await, utc("2026-06-08T14:00:00Z"));
}

#[sqlx::test]
async fn upload_leads_on_the_primary_and_a_follower_across_a_clock_change(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let calendar = add_calendar(&mut tx, "Main").await;
    let primary = add_channel(
        &mut tx,
        calendar,
        "YouTube",
        "America/Toronto",
        "1 day",
        None,
    )
    .await
    .unwrap();
    let facebook = add_channel(
        &mut tx,
        calendar,
        "Facebook",
        "Europe/London",
        "3 days",
        Some((primary, "1 day")),
    )
    .await
    .unwrap();
    let series = add_series(&mut tx, primary, "Weekly").await.unwrap();
    // Monday 9 March 10:00 EDT, the day after Toronto springs forward.
    let video = add_video(&mut tx, series, "Ep", "2026-03-09 10:00").await;
    // The primary needs it on Sunday 10:00 EDT, 24 clock hours back but 24 real hours too.
    let (live, upload_by) = on_channel(&mut tx, video, primary).await;
    assert_eq!(live, utc("2026-03-09T14:00:00Z"));
    assert_eq!(upload_by, utc("2026-03-08T14:00:00Z"));
    // Facebook goes live Tuesday 10:00 EDT and needs it 3 clock days before: Saturday 10:00
    // EST, before the clocks changed, on the primary's clock (not London's).
    let (live, upload_by) = on_channel(&mut tx, video, facebook).await;
    assert_eq!(live, utc("2026-03-10T14:00:00Z"));
    assert_eq!(upload_by, utc("2026-03-07T15:00:00Z"));
    assert_eq!(live - upload_by, chrono::Duration::hours(71));
    // The finish is the earlier of the two.
    assert_eq!(finish(&mut tx, video).await, upload_by);
}

#[sqlx::test]
async fn a_new_video_gets_a_draft_on_its_primary_and_each_live_follower(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (calendar, primary, series) = toronto(&mut tx).await;
    add_channel(
        &mut tx,
        calendar,
        "Facebook",
        "America/Toronto",
        "0",
        Some((primary, "0")),
    )
    .await
    .unwrap();
    let gone = add_channel(
        &mut tx,
        calendar,
        "Old",
        "America/Toronto",
        "0",
        Some((primary, "0")),
    )
    .await
    .unwrap();
    sqlx::query!(
        "UPDATE channels SET archived_at = now() WHERE pkid = $1",
        gone
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    // Another primary's channel on the same calendar is not in this video's group.
    add_channel(&mut tx, calendar, "West", "America/Vancouver", "0", None)
        .await
        .unwrap();
    let video = add_video(&mut tx, series, "Ep", "2026-06-10 10:00").await;
    assert_eq!(
        published_on(&mut tx, video).await,
        vec!["Facebook", "YouTube"]
    );
    let drafts = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM publications p JOIN workflow_states ws ON ws.pkid = p.state_id
            WHERE p.video_id = $1 AND ws.code = 'planned'"#,
        video
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(drafts, 2);
}

#[sqlx::test]
async fn a_follower_added_later_gets_drafts_for_videos_still_to_come(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (calendar, primary, series) = toronto(&mut tx).await;
    let past = add_video(&mut tx, series, "Past", "2020-06-10 10:00").await;
    let coming = add_video(&mut tx, series, "Coming", "2099-06-10 10:00").await;
    let facebook = add_channel(
        &mut tx,
        calendar,
        "Facebook",
        "America/Toronto",
        "0",
        Some((primary, "1 day")),
    )
    .await
    .unwrap();
    publications::add_drafts_for_channel(&mut tx, facebook)
        .await
        .unwrap();
    assert_eq!(published_on(&mut tx, past).await, vec!["YouTube"]);
    assert_eq!(
        published_on(&mut tx, coming).await,
        vec!["Facebook", "YouTube"]
    );
    assert_eq!(
        on_channel(&mut tx, coming, facebook).await.0,
        utc("2099-06-11T14:00:00Z")
    );
}

/// What the Channels screen does to point a follower at another primary.
async fn repoint(
    conn: &mut PgConnection,
    follower: Uuid,
    primary: Uuid,
) -> Result<(), sqlx::Error> {
    publications::clear_channel_for_move(&mut *conn, follower, primary).await?;
    sqlx::query!(
        "UPDATE channels SET follows_channel_id = $2 WHERE pkid = $1",
        follower,
        primary
    )
    .execute(&mut *conn)
    .await?;
    publications::add_drafts_for_channel(conn, follower).await?;
    Ok(())
}

#[sqlx::test]
async fn a_follower_moved_to_another_primary_follows_its_videos_from_then_on(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (calendar, east, east_series) = toronto(&mut tx).await;
    let west = add_channel(&mut tx, calendar, "West", "America/Vancouver", "0", None)
        .await
        .unwrap();
    let west_series = add_series(&mut tx, west, "West weekly").await.unwrap();
    let facebook = add_channel(
        &mut tx,
        calendar,
        "Facebook",
        "America/Toronto",
        "0",
        Some((east, "1 day")),
    )
    .await
    .unwrap();
    let east_video = add_video(&mut tx, east_series, "East", "2099-06-10 10:00").await;
    let west_video = add_video(&mut tx, west_series, "West", "2099-06-10 10:00").await;
    assert_eq!(
        published_on(&mut tx, east_video).await,
        vec!["Facebook", "YouTube"]
    );

    repoint(&mut tx, facebook, west).await.unwrap();
    assert_eq!(published_on(&mut tx, east_video).await, vec!["YouTube"]);
    assert_eq!(
        published_on(&mut tx, west_video).await,
        vec!["Facebook", "West"]
    );
    // A day after 10:00 Pacific, on the new primary's clock.
    assert_eq!(
        on_channel(&mut tx, west_video, facebook).await.0,
        utc("2099-06-11T17:00:00Z")
    );

    // Once it has gone live with a west video, it can't move back.
    let on_facebook = publication(&mut tx, west_video, facebook).await;
    move_to(&mut tx, "publications", on_facebook, "scheduled")
        .await
        .unwrap();
    let refused = refusal(repoint(&mut tx, facebook, east).await);
    assert!(
        refused.contains("publications_channel_in_group"),
        "{refused}"
    );
}

#[sqlx::test]
async fn a_publication_outside_its_primarys_group_is_refused(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (calendar, _, series) = toronto(&mut tx).await;
    let west = add_channel(&mut tx, calendar, "West", "America/Vancouver", "0", None)
        .await
        .unwrap();
    let other_calendar = add_calendar(&mut tx, "Other").await;
    let elsewhere = add_channel(&mut tx, other_calendar, "Elsewhere", "UTC", "0", None)
        .await
        .unwrap();
    let video = add_video(&mut tx, series, "Ep", "2026-06-10 10:00").await;
    let add = |channel: Uuid| {
        sqlx::query_scalar!(
            "INSERT INTO publications (calendar_id, video_id, channel_id, primary_channel_id,
                                       workflow_id, state_id, visibility_id)
             SELECT v.calendar_id, v.pkid, $2, v.primary_channel_id, w.pkid, u.state_id,
                    (SELECT pkid FROM visibilities WHERE code = 'public')
               FROM videos v, workflows w
               JOIN workflow_state_usage u ON u.workflow_id = w.pkid AND u.is_initial
              WHERE v.pkid = $1 AND w.kind = 'publication' AND w.is_default
             RETURNING pkid",
            video,
            channel
        )
    };
    tx.commit().await.unwrap();
    // Another primary on the same calendar.
    let mut tx = audit_tx(&pool).await;
    let refused = refusal(add(west).fetch_one(&mut *tx).await);
    assert!(
        refused.contains("publications_channel_in_group"),
        "{refused}"
    );
    // A channel on another calendar.
    let mut tx = audit_tx(&pool).await;
    let refused = refusal(add(elsewhere).fetch_one(&mut *tx).await);
    assert!(refused.contains("publications_channel"), "{refused}");
}
