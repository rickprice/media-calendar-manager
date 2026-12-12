//! Cadence slots (CLAUDE.md rule 10). A cadence is a release rule read from English ("every
//! Monday at 10:00", "the first and third Wednesday of the month at 18:00") with the video
//! template its slots start from. Rules count on the series' clock (its time zone) from the
//! series' start and stop at its end. Laying out slots gives each a clock time
//! (`videos.release_local`), so 10:00 stays 10:00 when the clocks change; `local_to_utc` turns
//! it into a moment. These run against a real Postgres with the real zone rules.
//!
//! In 2026 Toronto springs forward on 8 March (02:00 -> 03:00) and falls back on 1 November
//! (02:00 -> 01:00). London falls back on 25 October.

mod common;

use chrono::{DateTime, NaiveDateTime, Utc};
use common::*;
use media_calendar_manager::library::{copy, rule::Rule, wizard};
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

/// A calendar with a primary channel (no upload lead), a series on it on Toronto's clock and a
/// bare video template.
async fn toronto(conn: &mut PgConnection) -> Show {
    let calendar = add_calendar(conn, "Main").await;
    let primary = add_channel(conn, calendar, "YouTube", "0", None)
        .await
        .unwrap();
    let series = add_series(conn, primary, "Weekly", "America/Toronto")
        .await
        .unwrap();
    let template = add_template(conn, calendar, "Episode").await;
    Show {
        calendar,
        primary,
        series,
        template,
    }
}

/// A video template whose brief is its name, to tell which one a slot came from.
async fn add_template(conn: &mut PgConnection, calendar: Uuid, name: &str) -> Uuid {
    let template = add_video_template(conn, calendar, name).await;
    sqlx::query!(
        "UPDATE video_templates SET brief = name WHERE pkid = $1",
        template
    )
    .execute(conn)
    .await
    .unwrap();
    template
}

/// Starts the show's series at the clock time `at` on its clock, ending at `end` if given.
async fn run(conn: &mut PgConnection, show: &Show, at: &str, end: Option<&str>) {
    sqlx::query!(
        "UPDATE series s SET starts_at = local_to_utc($2, tz.code), ends_at = local_to_utc($3, tz.code)
           FROM time_zones tz WHERE tz.pkid = s.time_zone_id AND s.pkid = $1",
        show.series,
        local(at),
        end.map(local)
    )
    .execute(conn)
    .await
    .unwrap();
}

/// Gives the show's series the cadence `text`, its slots made from `template`.
async fn cadence(conn: &mut PgConnection, show: &Show, text: &str, template: Uuid) -> Uuid {
    let rule = Rule::parse(text).unwrap();
    copy::add_cadence(conn, show.series, template, text, &rule)
        .await
        .unwrap()
        .unwrap()
}

/// Lays out the next `n` slots of the show's series (None: every one up to its end) after its
/// last episode, as the Series screen does but without its "not before now", so the dates here
/// can be fixed ones in the past.
async fn more(conn: &mut PgConnection, show: &Show, n: Option<i32>) -> Vec<Uuid> {
    let from = sqlx::query_scalar!(
        r#"SELECT greatest((SELECT max(v.release_local) + INTERVAL '1 second' FROM videos v
                             WHERE v.series_id = s.pkid AND v.archived_at IS NULL),
                           s.starts_at AT TIME ZONE tz.code) AS "from!"
             FROM series s JOIN time_zones tz ON tz.pkid = s.time_zone_id
            WHERE s.pkid = $1"#,
        show.series
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    let slots = copy::slots_from(conn, show.series, from, n, 500)
        .await
        .unwrap();
    copy::add_slots(conn, show.series, &slots).await.unwrap()
}

/// Starts the series at `start`, gives it `rule` from the show's template and lays out `n`.
async fn lay_out(
    conn: &mut PgConnection,
    show: &Show,
    start: &str,
    rule: &str,
    n: i32,
) -> Vec<Uuid> {
    run(conn, show, start, None).await;
    cadence(conn, show, rule, show.template).await;
    more(conn, show, Some(n)).await
}

/// (episode_number, working_title, release_local as 'YYYY-MM-DD HH:MM', release_at, brief) of
/// each video, in release order.
async fn slots(
    conn: &mut PgConnection,
    videos: &[Uuid],
) -> Vec<(i32, String, String, DateTime<Utc>, String)> {
    sqlx::query!(
        r#"SELECT episode_number AS "n!", working_title AS "title!",
                  to_char(release_local, 'YYYY-MM-DD HH24:MI') AS "clock!",
                  release_at AS "at!", brief AS "brief!"
             FROM planned_videos WHERE pkid = ANY($1) ORDER BY release_local"#,
        videos
    )
    .fetch_all(conn)
    .await
    .unwrap()
    .into_iter()
    .map(|r| (r.n, r.title, r.clock, r.at, r.brief))
    .collect()
}

fn clocks(rows: &[(i32, String, String, DateTime<Utc>, String)]) -> Vec<&str> {
    rows.iter().map(|r| r.2.as_str()).collect()
}

// ===== Daylight saving =====

#[sqlx::test]
async fn weekly_slots_keep_their_clock_time_when_the_clocks_fall_back(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let show = toronto(&mut tx).await;
    let videos = lay_out(
        &mut tx,
        &show,
        "2026-10-20 00:00",
        "every Tuesday at 10:00",
        3,
    )
    .await;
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
    let videos = lay_out(
        &mut tx,
        &show,
        "2026-03-01 00:00",
        "every Tuesday at 10am",
        2,
    )
    .await;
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
    let videos = lay_out(
        &mut tx,
        &show,
        "2026-03-01 00:00",
        "every Sunday at 2:30",
        3,
    )
    .await;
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
    let videos = lay_out(
        &mut tx,
        &show,
        "2026-10-25 00:00",
        "every Sunday at 1:30",
        3,
    )
    .await;
    let rows = slots(&mut tx, &videos).await;
    assert_eq!(rows[0].3, utc("2026-10-25T05:30:00Z"));
    assert_eq!(rows[1].3, utc("2026-11-01T05:30:00Z")); // the EDT one
    assert_eq!(rows[2].3, utc("2026-11-08T06:30:00Z"));
}

// ===== Rule shapes =====

#[sqlx::test]
async fn two_days_a_week_alternate_and_number_on(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let show = toronto(&mut tx).await;
    // Starting Thursday 22 October.
    let videos = lay_out(
        &mut tx,
        &show,
        "2026-10-22 00:00",
        "every Tuesday and Thursday at 10:00",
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
}

#[sqlx::test]
async fn a_slot_before_the_start_on_its_first_day_is_left_out(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let show = toronto(&mut tx).await;
    // Starting Tuesday at noon, so that Tuesday's 10:00 is before the series.
    let videos = lay_out(
        &mut tx,
        &show,
        "2026-10-20 12:00",
        "every Tuesday at 10:00",
        1,
    )
    .await;
    assert_eq!(clocks(&slots(&mut tx, &videos).await), ["2026-10-27 10:00"]);
}

#[sqlx::test]
async fn every_other_friday_counts_from_the_series_start_and_keeps_its_week(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let show = toronto(&mut tx).await;
    // The series starts on Monday 4 January, so its first Friday is the 8th.
    let first = lay_out(
        &mut tx,
        &show,
        "2027-01-04 00:00",
        "every other Friday at 18:00",
        2,
    )
    .await;
    // Slots added later stay in the same fortnight.
    let later = more(&mut tx, &show, Some(1)).await;
    let all: Vec<Uuid> = first.iter().chain(later.iter()).copied().collect();
    assert_eq!(
        clocks(&slots(&mut tx, &all).await),
        ["2027-01-08 18:00", "2027-01-22 18:00", "2027-02-05 18:00"]
    );
}

#[sqlx::test]
async fn every_two_days_counts_from_the_series_start(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let show = toronto(&mut tx).await;
    let videos = lay_out(
        &mut tx,
        &show,
        "2026-02-27 00:00",
        "every 2 days at 19:15",
        3,
    )
    .await;
    assert_eq!(
        clocks(&slots(&mut tx, &videos).await),
        ["2026-02-27 19:15", "2026-03-01 19:15", "2026-03-03 19:15"]
    );
}

#[sqlx::test]
async fn the_first_and_third_wednesday_of_each_month(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let show = toronto(&mut tx).await;
    let videos = lay_out(
        &mut tx,
        &show,
        "2026-01-01 00:00",
        "the first and third Wednesday of the month at 18:00",
        5,
    )
    .await;
    assert_eq!(
        clocks(&slots(&mut tx, &videos).await),
        [
            "2026-01-07 18:00",
            "2026-01-21 18:00",
            "2026-02-04 18:00",
            "2026-02-18 18:00",
            "2026-03-04 18:00"
        ]
    );
}

#[sqlx::test]
async fn a_month_without_a_fifth_wednesday_has_no_release(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let show = toronto(&mut tx).await;
    let videos = lay_out(
        &mut tx,
        &show,
        "2026-01-01 00:00",
        "the fifth Wednesday of every month at 18:00",
        4,
    )
    .await;
    assert_eq!(
        clocks(&slots(&mut tx, &videos).await),
        [
            "2026-04-29 18:00",
            "2026-07-29 18:00",
            "2026-09-30 18:00",
            "2026-12-30 18:00"
        ]
    );
}

#[sqlx::test]
async fn the_last_friday_of_each_month(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let show = toronto(&mut tx).await;
    let videos = lay_out(
        &mut tx,
        &show,
        "2026-01-01 00:00",
        "the last Friday of the month at 12:00",
        3,
    )
    .await;
    assert_eq!(
        clocks(&slots(&mut tx, &videos).await),
        ["2026-01-30 12:00", "2026-02-27 12:00", "2026-03-27 12:00"]
    );
}

#[sqlx::test]
async fn the_31st_skips_short_months_and_the_last_day_never_does(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let show = toronto(&mut tx).await;
    let videos = lay_out(
        &mut tx,
        &show,
        "2026-01-01 00:00",
        "the 31st of every month at 09:00",
        3,
    )
    .await;
    assert_eq!(
        clocks(&slots(&mut tx, &videos).await),
        ["2026-01-31 09:00", "2026-03-31 09:00", "2026-05-31 09:00"]
    );

    let other = toronto_on(&mut tx, "Second").await;
    let videos = lay_out(
        &mut tx,
        &other,
        "2026-01-01 00:00",
        "the last day of every month at 23:00",
        3,
    )
    .await;
    assert_eq!(
        clocks(&slots(&mut tx, &videos).await),
        ["2026-01-31 23:00", "2026-02-28 23:00", "2026-03-31 23:00"]
    );
}

/// Another show like [`toronto`], on a calendar named `name`.
async fn toronto_on(conn: &mut PgConnection, name: &str) -> Show {
    let calendar = add_calendar(conn, name).await;
    let primary = add_channel(conn, calendar, "YouTube", "0", None)
        .await
        .unwrap();
    let series = add_series(conn, primary, "Weekly", "America/Toronto")
        .await
        .unwrap();
    let template = add_template(conn, calendar, "Episode").await;
    Show {
        calendar,
        primary,
        series,
        template,
    }
}

// ===== Several cadences =====

#[sqlx::test]
async fn each_cadence_makes_its_slots_from_its_own_template(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let show = toronto(&mut tx).await;
    let interview = add_template(&mut tx, show.calendar, "Interview").await;
    let roundup = add_template(&mut tx, show.calendar, "Roundup").await;
    run(&mut tx, &show, "2026-06-01 00:00", None).await;
    cadence(&mut tx, &show, "every Monday at 10:00", interview).await;
    cadence(&mut tx, &show, "every Friday at 18:00", roundup).await;
    let videos = more(&mut tx, &show, Some(4)).await;
    let rows = slots(&mut tx, &videos).await;
    let got: Vec<(&str, &str, i32)> = rows
        .iter()
        .map(|r| (r.2.as_str(), r.4.as_str(), r.0))
        .collect();
    assert_eq!(
        got,
        [
            ("2026-06-01 10:00", "Interview", 1),
            ("2026-06-05 18:00", "Roundup", 2),
            ("2026-06-08 10:00", "Interview", 3),
            ("2026-06-12 18:00", "Roundup", 4),
        ]
    );
    // Each slot is in its own template's workflow with the template's rundown and publishing.
    let drafts = sqlx::query_scalar!(
        "SELECT count(*) FROM publications WHERE video_id = ANY($1) AND archived_at IS NULL",
        &videos
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(drafts, Some(4));
}

#[sqlx::test]
async fn when_two_cadences_meet_the_narrower_one_makes_the_slot(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let show = toronto(&mut tx).await;
    let special = add_template(&mut tx, show.calendar, "Special").await;
    run(&mut tx, &show, "2026-06-01 00:00", None).await;
    cadence(&mut tx, &show, "every Monday at 10:00", show.template).await;
    cadence(
        &mut tx,
        &show,
        "the first Monday of the month at 10:00",
        special,
    )
    .await;
    let videos = more(&mut tx, &show, Some(6)).await;
    let rows = slots(&mut tx, &videos).await;
    let got: Vec<(&str, &str)> = rows.iter().map(|r| (r.2.as_str(), r.4.as_str())).collect();
    assert_eq!(
        got,
        [
            ("2026-06-01 10:00", "Special"),
            ("2026-06-08 10:00", "Episode"),
            ("2026-06-15 10:00", "Episode"),
            ("2026-06-22 10:00", "Episode"),
            ("2026-06-29 10:00", "Episode"),
            ("2026-07-06 10:00", "Special"),
        ]
    );
}

// ===== The series' start and end =====

#[sqlx::test]
async fn an_ending_series_counts_its_episodes_and_fills_to_its_end(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let show = toronto(&mut tx).await;
    run(&mut tx, &show, "2026-01-01 00:00", Some("2026-03-31 23:59")).await;
    let rule = cadence(&mut tx, &show, "every Monday at 10:00", show.template).await;
    let count = || sqlx::query_scalar!("SELECT series_planned_count($1)", show.series);
    // The Mondays of the first quarter of 2026.
    assert_eq!(count().fetch_one(&mut *tx).await.unwrap(), Some(13));
    let videos = more(&mut tx, &show, None).await;
    let rows = slots(&mut tx, &videos).await;
    assert_eq!(rows.len(), 13);
    assert_eq!(rows[0].2, "2026-01-05 10:00");
    assert_eq!(rows[12].2, "2026-03-30 10:00");
    // Nothing is left to lay out.
    assert!(more(&mut tx, &show, None).await.is_empty());

    // The count follows the rules, with nothing stored to go stale: a second weekday adds the
    // Thursdays, and retiring the Monday rule takes its dates out of the count.
    cadence(&mut tx, &show, "every Thursday at 10:00", show.template).await;
    assert_eq!(count().fetch_one(&mut *tx).await.unwrap(), Some(26));
    sqlx::query!(
        "UPDATE cadences SET archived_at = now() WHERE pkid = $1",
        rule
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    assert_eq!(count().fetch_one(&mut *tx).await.unwrap(), Some(13));
}

#[sqlx::test]
async fn the_next_slots_are_never_in_the_past(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let show = toronto(&mut tx).await;
    run(&mut tx, &show, "2020-01-01 00:00", None).await;
    let from = copy::next_slot_from(&mut tx, show.series).await.unwrap();
    assert!(from > chrono::Utc::now().naive_utc() - chrono::Duration::days(1));
}

#[sqlx::test]
async fn an_open_ended_series_has_no_count(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let show = toronto(&mut tx).await;
    cadence(&mut tx, &show, "every Monday at 10:00", show.template).await;
    let count = sqlx::query_scalar!("SELECT series_planned_count($1)", show.series)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(count, None);
}

#[sqlx::test]
async fn a_series_ends_after_it_starts(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let show = toronto(&mut tx).await;
    let refused = refusal(
        sqlx::query!(
            "UPDATE series SET ends_at = starts_at WHERE pkid = $1",
            show.series
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(refused.contains("series_dates_ok"), "{refused}");
}

// ===== What the database refuses =====

#[sqlx::test]
async fn a_rule_whose_parts_dont_fit_its_frequency_is_refused(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let show = toronto(&mut tx).await;
    let insert = |frequency: &'static str, weekdays: Vec<i32>, places: Vec<i32>, days: Vec<i32>| {
        sqlx::query!(
            "INSERT INTO cadences (calendar_id, series_id, video_template_id, rule_text,
                                   frequency, weekdays, places, month_days, release_time)
             VALUES ($1, $2, $3, 'x', $4, $5, $6, $7, INTERVAL '10 hours')",
            show.calendar,
            show.series,
            show.template,
            frequency,
            &weekdays,
            &places,
            &days
        )
    };
    for (frequency, weekdays, places, days) in [
        ("weekly", vec![], vec![], vec![]),
        ("weekly", vec![1], vec![], vec![15]),
        ("monthly", vec![3], vec![], vec![]),
        ("monthly", vec![3], vec![1], vec![1]),
        ("daily", vec![1], vec![], vec![]),
    ] {
        let mut sp = sqlx::Connection::begin(&mut *tx).await.unwrap();
        let refused = refusal(
            insert(frequency, weekdays, places, days)
                .execute(&mut *sp)
                .await,
        );
        assert!(refused.contains("cadences_parts_fit"), "{refused}");
        sp.rollback().await.unwrap();
    }
    for (weekdays, places, days, rule) in [
        (vec![8], vec![], vec![], "cadences_weekdays_ok"),
        (vec![1, 1], vec![], vec![], "cadences_weekdays_ok"),
    ] {
        let mut sp = sqlx::Connection::begin(&mut *tx).await.unwrap();
        let refused = refusal(
            insert("weekly", weekdays, places, days)
                .execute(&mut *sp)
                .await,
        );
        assert!(refused.contains(rule), "{refused}");
        sp.rollback().await.unwrap();
    }
    let mut sp = sqlx::Connection::begin(&mut *tx).await.unwrap();
    let refused = refusal(
        insert("monthly", vec![], vec![], vec![32])
            .execute(&mut *sp)
            .await,
    );
    assert!(refused.contains("cadences_month_days_ok"), "{refused}");
    sp.rollback().await.unwrap();
}

#[sqlx::test]
async fn a_cadences_template_is_on_the_series_calendar(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let show = toronto(&mut tx).await;
    let other = add_calendar(&mut tx, "Other").await;
    let theirs = add_template(&mut tx, other, "Theirs").await;
    let rule = Rule::parse("every Monday at 10:00").unwrap();
    let refused = refusal(
        copy::add_cadence(&mut tx, show.series, theirs, "every Monday at 10:00", &rule).await,
    );
    assert!(
        refused.contains("cadences_template_on_calendar"),
        "{refused}"
    );
}

// ===== Adding and moving slots =====

#[sqlx::test]
async fn more_slots_follow_the_last_episode_and_a_new_cadence_moves_nothing(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let show = toronto(&mut tx).await;
    let first = lay_out(
        &mut tx,
        &show,
        "2030-01-01 00:00",
        "every Tuesday at 10:00",
        2,
    )
    .await;
    // Swap Tuesdays for Fridays: the two Tuesdays stay put; new slots are Fridays after them.
    sqlx::query!(
        "UPDATE cadences SET archived_at = now() WHERE series_id = $1",
        show.series
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    cadence(&mut tx, &show, "every Friday at 18:00", show.template).await;
    let later = more(&mut tx, &show, Some(2)).await;
    let all: Vec<Uuid> = first.iter().chain(later.iter()).copied().collect();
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
    let videos = lay_out(
        &mut tx,
        &show,
        "2026-10-20 00:00",
        "every Tuesday at 10:00",
        3,
    )
    .await;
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

// ===== Trading slots =====

/// Which of `videos` (by index) fills each slot, in release order, with the slot's episode
/// number and clock time.
async fn running_order(conn: &mut PgConnection, videos: &[Uuid]) -> Vec<(usize, i32, String)> {
    sqlx::query!(
        r#"SELECT pkid, episode_number AS "n!", to_char(release_local, 'YYYY-MM-DD HH24:MI') AS "clock!"
             FROM videos WHERE pkid = ANY($1) ORDER BY release_local"#,
        videos
    )
    .fetch_all(conn)
    .await
    .unwrap()
    .into_iter()
    .map(|r| (videos.iter().position(|v| *v == r.pkid).unwrap(), r.n, r.clock))
    .collect()
}

fn fills(order: &[(usize, i32, String)]) -> Vec<usize> {
    order.iter().map(|r| r.0).collect()
}

#[sqlx::test]
async fn moving_an_episode_to_another_slot_keeps_the_schedule_across_the_clock_change(
    pool: PgPool,
) {
    let mut tx = audit_tx(&pool).await;
    let show = toronto(&mut tx).await;
    // Tuesdays either side of the 7 November 2027 fall-back.
    let videos = lay_out(
        &mut tx,
        &show,
        "2027-10-26 00:00",
        "every Tuesday at 10:00",
        4,
    )
    .await;
    // The fourth idea goes first; the others each step a slot later. The numbers and times
    // belong to the slots, so they read 1-4 down the list as before.
    wizard::move_to_slot(&mut tx, videos[3], videos[0])
        .await
        .unwrap()
        .unwrap();
    let order = running_order(&mut tx, &videos).await;
    assert_eq!(fills(&order), [3, 0, 1, 2]);
    assert_eq!(
        order
            .iter()
            .map(|r| (r.1, r.2.as_str()))
            .collect::<Vec<_>>(),
        [
            (1, "2027-10-26 10:00"),
            (2, "2027-11-02 10:00"),
            (3, "2027-11-09 10:00"),
            (4, "2027-11-16 10:00"),
        ]
    );
    let rows = slots(&mut tx, &videos).await;
    assert_eq!(rows[0].3, utc("2027-10-26T14:00:00Z")); // EDT
    assert_eq!(rows[2].3, utc("2027-11-09T15:00:00Z")); // EST: the clock time, not the moment, moved
                                                        // And back to the end: the others step a slot earlier.
    wizard::move_to_slot(&mut tx, videos[3], videos[2])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(fills(&running_order(&mut tx, &videos).await), [0, 1, 2, 3]);
    // Two neighbours just trade.
    wizard::move_to_slot(&mut tx, videos[1], videos[2])
        .await
        .unwrap()
        .unwrap();
    let order = running_order(&mut tx, &videos).await;
    assert_eq!(fills(&order), [0, 2, 1, 3]);
    assert_eq!(order.iter().map(|r| r.1).collect::<Vec<_>>(), [1, 2, 3, 4]);
}

#[sqlx::test]
async fn other_formats_stay_put_and_released_episodes_never_move(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let show = toronto(&mut tx).await;
    let videos = lay_out(
        &mut tx,
        &show,
        "2030-03-05 00:00",
        "every Tuesday at 10:00",
        4,
    )
    .await;
    // The second is a short: moving the fourth into the first's slot passes over it.
    sqlx::query!(
        "UPDATE videos SET format_id = (SELECT pkid FROM video_formats WHERE code = 'short')
          WHERE pkid = $1",
        videos[1]
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    wizard::move_to_slot(&mut tx, videos[3], videos[0])
        .await
        .unwrap()
        .unwrap();
    let order = running_order(&mut tx, &videos).await;
    assert_eq!(fills(&order), [3, 1, 0, 2]);
    assert_eq!(order.iter().map(|r| r.1).collect::<Vec<_>>(), [1, 2, 3, 4]);
    let refused = wizard::move_to_slot(&mut tx, videos[1], videos[0])
        .await
        .unwrap()
        .unwrap_err();
    assert!(refused.contains("same format"), "{refused}");
    // The first (now third) is published: nothing moves across it.
    sqlx::query!(
        "UPDATE publications SET published_at = now() WHERE video_id = $1",
        videos[0]
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let refused = wizard::move_to_slot(&mut tx, videos[3], videos[2])
        .await
        .unwrap()
        .unwrap_err();
    assert!(refused.contains("already out"), "{refused}");
    // A release that has passed is out too.
    let old = toronto_on(&mut tx, "Old").await;
    let past = lay_out(
        &mut tx,
        &old,
        "2020-03-03 00:00",
        "every Tuesday at 10:00",
        2,
    )
    .await;
    let refused = wizard::move_to_slot(&mut tx, past[1], past[0])
        .await
        .unwrap()
        .unwrap_err();
    assert!(refused.contains("already out"), "{refused}");
}

// ===== Followers, upload leads and zone changes =====

#[sqlx::test]
async fn a_slots_follower_delay_and_upload_lead_count_on_the_series_clock(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let show = toronto(&mut tx).await;
    let follower = add_channel(
        &mut tx,
        show.calendar,
        "Facebook",
        "2 hours",
        Some((show.primary, "1 day")),
    )
    .await
    .unwrap();
    // Saturday 31 October 10:00 EDT; the follower goes out a day later, Sunday 10:00 EST.
    let videos = lay_out(
        &mut tx,
        &show,
        "2026-10-31 00:00",
        "every Saturday at 10:00",
        1,
    )
    .await;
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
async fn slots_keep_their_clock_time_when_the_series_changes_zone(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let show = toronto(&mut tx).await;
    let first = lay_out(
        &mut tx,
        &show,
        "2030-10-15 00:00",
        "every Tuesday at 10:00",
        1,
    )
    .await;
    sqlx::query!(
        "UPDATE series SET time_zone_id = (SELECT pkid FROM time_zones WHERE code = 'Europe/London')
          WHERE pkid = $1",
        show.series
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let later = more(&mut tx, &show, Some(2)).await;
    let all: Vec<Uuid> = first.iter().chain(later.iter()).copied().collect();
    let rows = slots(&mut tx, &all).await;
    // The rule has no zone of its own: Tuesdays at 10:00 on whatever clock the series keeps.
    assert_eq!(
        clocks(&rows),
        ["2030-10-15 10:00", "2030-10-22 10:00", "2030-10-29 10:00"]
    );
    assert_eq!(rows[0].3, utc("2030-10-15T09:00:00Z")); // 10:00 BST
    assert_eq!(rows[2].3, utc("2030-10-29T10:00:00Z")); // 10:00 GMT, after 27 October
}
