//! Stage 6's database rules: nobody and no room in two places at once, bookings inside
//! employment, shoot needs on a workflow tagged for their type and due during the shoot, talent
//! releases in the publish check, and the new rows on the calendar and the problems report.

mod common;

use chrono::{Duration, Utc};
use common::*;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

/// A calendar with a primary channel in `zone` and a series on it.
async fn setup(conn: &mut PgConnection, name: &str, zone: &str) -> (Uuid, Uuid, Uuid) {
    let calendar = add_calendar(conn, name).await;
    let channel = add_channel(conn, calendar, &format!("{name} YouTube"), zone, "0", None)
        .await
        .unwrap();
    let series = add_series(conn, channel, "Weekly").await.unwrap();
    (calendar, channel, series)
}

/// A UTC moment `hours` from now, as text for an appointment.
fn at(hours: i64) -> String {
    (Utc::now() + Duration::hours(hours)).to_rfc3339()
}

/// A UTC moment as the database shows it, to compare times.
async fn utc(conn: &mut PgConnection, sql: &str, id: Uuid) -> String {
    let wrapped = format!(
        "SELECT to_char(({sql}) AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') FROM ({}) q",
        "SELECT $1::uuid AS id"
    );
    sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(wrapped))
        .bind(id)
        .fetch_one(conn)
        .await
        .unwrap()
}

#[sqlx::test]
async fn every_new_table_is_audited_guarded_and_never_deleted(pool: PgPool) {
    let tables = [
        "appointments",
        "resources",
        "appointment_resources",
        "crews",
        "crew_members",
        "appointment_people",
        "vendors",
        "shoot_needs",
        "talent",
        "appointment_talent",
        "talent_releases",
    ];
    for table in tables {
        let triggers: Vec<String> = sqlx::query_scalar!(
            r#"SELECT tgname AS "name!" FROM pg_trigger
                WHERE tgrelid = $1::text::regclass AND NOT tgisinternal ORDER BY 1"#,
            table
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        for wanted in ["audit", "no_delete", "no_truncate"] {
            assert!(
                triggers.iter().any(|t| t == wanted),
                "{table} lacks {wanted}: {triggers:?}"
            );
        }
    }
    let steps = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM pg_trigger
            WHERE tgrelid = 'shoot_needs'::regclass AND tgname = 'workflow_step'"#
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(steps, 1, "shoot_needs is not under workflow control");
}

#[sqlx::test]
async fn nobody_is_booked_in_two_places_at_once(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (_, _, series) = setup(&mut tx, "Main", "UTC").await;
    let video = add_video(&mut tx, series, "Ep", "2027-06-01 10:00").await;
    let sam = add_user(&mut tx, "sam").await;
    let kim = add_user(&mut tx, "kim").await;
    let morning = add_appointment(
        &mut tx,
        video,
        "Morning shoot",
        "2027-05-01 09:00Z",
        "2027-05-01 12:00Z",
    )
    .await
    .unwrap();
    let overlap = add_appointment(
        &mut tx,
        video,
        "Interview",
        "2027-05-01 11:00Z",
        "2027-05-01 13:00Z",
    )
    .await
    .unwrap();
    let afternoon = add_appointment(
        &mut tx,
        video,
        "Afternoon",
        "2027-05-01 12:00Z",
        "2027-05-01 15:00Z",
    )
    .await
    .unwrap();
    book_person(&mut tx, morning, sam).await.unwrap();
    // Back to back is fine: periods are half-open.
    book_person(&mut tx, afternoon, sam).await.unwrap();
    book_person(&mut tx, overlap, kim).await.unwrap();
    tx.commit().await.unwrap();

    let mut tx = audit_tx(&pool).await;
    let refused = refusal(book_person(&mut tx, overlap, sam).await);
    assert!(
        refused.contains("appointment_people_no_double_booking"),
        "{refused}"
    );
    drop(tx);

    // The same person twice on one appointment is refused too.
    let mut tx = audit_tx(&pool).await;
    let refused = refusal(book_person(&mut tx, morning, sam).await);
    assert!(
        refused.contains("appointment_people_once")
            || refused.contains("appointment_people_no_double_booking"),
        "{refused}"
    );
    drop(tx);

    // Kim is on the interview, which overlaps the afternoon.
    let mut tx = audit_tx(&pool).await;
    let refused = refusal(book_person(&mut tx, afternoon, kim).await);
    assert!(
        refused.contains("appointment_people_no_double_booking"),
        "{refused}"
    );
    drop(tx);

    // Moving an appointment into a clash is refused, through the copied time.
    let mut tx = audit_tx(&pool).await;
    let lunch = add_appointment(
        &mut tx,
        video,
        "Lunch",
        "2027-05-01 16:00Z",
        "2027-05-01 17:00Z",
    )
    .await
    .unwrap();
    book_person(&mut tx, lunch, sam).await.unwrap();
    tx.commit().await.unwrap();
    let mut tx = audit_tx(&pool).await;
    let refused = refusal(
        sqlx::query!(
            "UPDATE appointments SET starts_at = '2027-05-01 14:00Z' WHERE pkid = $1",
            lunch
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(
        refused.contains("appointment_people_no_double_booking"),
        "{refused}"
    );
    drop(tx);

    // Archiving the afternoon frees Sam for it; bringing it back would clash again.
    let mut tx = audit_tx(&pool).await;
    sqlx::query!(
        "UPDATE appointments SET archived_at = now() WHERE pkid = $1",
        afternoon
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query!(
        "UPDATE appointments SET starts_at = '2027-05-01 14:00Z' WHERE pkid = $1",
        lunch
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let mut tx = audit_tx(&pool).await;
    let refused = refusal(
        sqlx::query!(
            "UPDATE appointments SET archived_at = NULL WHERE pkid = $1",
            afternoon
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(
        refused.contains("appointment_people_no_double_booking"),
        "{refused}"
    );
}

#[sqlx::test]
async fn a_room_is_booked_once_at_a_time_but_a_location_hosts_any_number(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (_, _, series) = setup(&mut tx, "Main", "UTC").await;
    let video = add_video(&mut tx, series, "Ep", "2027-06-01 10:00").await;
    let studio = add_room(&mut tx, "Studio 2").await;
    let first = add_appointment(
        &mut tx,
        video,
        "First",
        "2027-05-01 09:00Z",
        "2027-05-01 12:00Z",
    )
    .await
    .unwrap();
    let second = add_appointment(
        &mut tx,
        video,
        "Second",
        "2027-05-01 10:00Z",
        "2027-05-01 11:00Z",
    )
    .await
    .unwrap();
    sqlx::query!(
        "UPDATE appointments SET location = 'Park' WHERE pkid = ANY($1)",
        &[first, second]
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    book_room(&mut tx, first, studio).await.unwrap();
    tx.commit().await.unwrap();

    let mut tx = audit_tx(&pool).await;
    let refused = refusal(book_room(&mut tx, second, studio).await);
    assert!(
        refused.contains("appointment_resources_no_double_booking"),
        "{refused}"
    );
    drop(tx);

    // Cancelling the first booking frees the room.
    let mut tx = audit_tx(&pool).await;
    sqlx::query!(
        "UPDATE appointment_resources SET archived_at = now() WHERE appointment_id = $1",
        first
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    book_room(&mut tx, second, studio).await.unwrap();
    tx.commit().await.unwrap();
}

#[sqlx::test]
async fn people_are_booked_only_while_they_work_here(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (_, _, series) = setup(&mut tx, "Main", "UTC").await;
    let video = add_video(&mut tx, series, "Ep", "2027-06-01 10:00").await;
    let leaving = add_user_between(&mut tx, "leaving", days(-10), Some(days(20))).await;
    let past_end = add_appointment(&mut tx, video, "Late shoot", &at(24 * 30), &at(24 * 30 + 2))
        .await
        .unwrap();
    let soon = add_appointment(&mut tx, video, "Soon", &at(24 * 5), &at(24 * 5 + 2))
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let mut tx = audit_tx(&pool).await;
    let refused = refusal(book_person(&mut tx, past_end, leaving).await);
    assert!(
        refused.contains("appointment_people_inside_employment"),
        "{refused}"
    );
    drop(tx);

    let mut tx = audit_tx(&pool).await;
    let booking = book_person(&mut tx, soon, leaving).await.unwrap();
    tx.commit().await.unwrap();

    // Ending them before a booking ahead is refused...
    let mut tx = audit_tx(&pool).await;
    let refused = refusal(
        sqlx::query!(
            "UPDATE users SET ended_at = now() + interval '1 day' WHERE pkid = $1",
            leaving
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(
        refused.contains("appointment_people_inside_employment"),
        "{refused}"
    );
    drop(tx);

    // ...and so is moving the shoot past their last day.
    let mut tx = audit_tx(&pool).await;
    let refused = refusal(
        sqlx::query!(
            "UPDATE appointments SET starts_at = $2::text::timestamptz, ends_at = $3::text::timestamptz
              WHERE pkid = $1",
            soon,
            at(24 * 25),
            at(24 * 25 + 2)
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(
        refused.contains("appointment_people_inside_employment"),
        "{refused}"
    );
    drop(tx);

    // Once the booking is cancelled, they can leave.
    let mut tx = audit_tx(&pool).await;
    sqlx::query!(
        "UPDATE appointment_people SET archived_at = now() WHERE pkid = $1",
        booking
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query!(
        "UPDATE users SET ended_at = now() + interval '1 day' WHERE pkid = $1",
        leaving
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

#[sqlx::test]
async fn crew_membership_sits_inside_employment(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let sam = add_user_between(&mut tx, "sam", days(-10), Some(days(10))).await;
    let crew = add_crew(&mut tx, "Crew A", &[]).await;
    tx.commit().await.unwrap();
    let mut tx = audit_tx(&pool).await;
    let refused = refusal(
        sqlx::query!(
            "INSERT INTO crew_members (crew_id, user_id, starts_at, ends_at, employment)
             SELECT $1, pkid, started_at, now() + interval '20 days', employment
               FROM users WHERE pkid = $2",
            crew,
            sam
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(
        refused.contains("crew_members_inside_employment"),
        "{refused}"
    );
}

#[sqlx::test]
async fn an_appointment_and_its_bookings_stay_on_its_videos_calendar(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (_, _, main_series) = setup(&mut tx, "Main", "UTC").await;
    let (other, _, other_series) = setup(&mut tx, "Other", "UTC").await;
    let video = add_video(&mut tx, main_series, "Ep", "2027-06-01 10:00").await;
    let elsewhere = add_video(&mut tx, other_series, "Theirs", "2027-06-01 10:00").await;
    let shoot = add_appointment(
        &mut tx,
        video,
        "Shoot",
        "2027-05-01 09:00Z",
        "2027-05-01 12:00Z",
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let mut tx = audit_tx(&pool).await;
    let refused = refusal(
        sqlx::query!(
            "UPDATE appointments SET video_id = $2 WHERE pkid = $1",
            shoot,
            elsewhere
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(
        refused.contains("appointments_video_on_calendar"),
        "{refused}"
    );
    drop(tx);

    let mut tx = audit_tx(&pool).await;
    let sam = add_user(&mut tx, "sam").await;
    let refused = refusal(
        sqlx::query!(
            "INSERT INTO appointment_people (calendar_id, appointment_id, user_id, period,
                                             appointment_live, employment)
             SELECT $3, a.pkid, u.pkid, a.period, a.is_live, u.employment
               FROM appointments a, users u WHERE a.pkid = $1 AND u.pkid = $2",
            shoot,
            sam,
            other
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(
        refused.contains("appointment_people_on_appointment"),
        "{refused}"
    );
}

#[sqlx::test]
async fn a_shoot_need_runs_on_a_workflow_for_its_type_and_is_due_during_the_shoot(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (_, _, series) = setup(&mut tx, "Main", "UTC").await;
    let video = add_video(&mut tx, series, "Ep", "2027-06-01 10:00").await;
    let shoot = add_appointment(
        &mut tx,
        video,
        "Shoot",
        "2027-05-01 09:00Z",
        "2027-05-01 17:00Z",
    )
    .await
    .unwrap();
    let lunch = add_shoot_need(&mut tx, shoot, "Crew lunch", "food", "4 hours", None)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    // Food can't run on the Rental workflow.
    let mut tx = audit_tx(&pool).await;
    let refused =
        refusal(add_shoot_need(&mut tx, shoot, "Snacks", "food", "1 hour", Some("Rental")).await);
    assert!(
        refused.contains("shoot_needs_workflow_for_type"),
        "{refused}"
    );
    drop(tx);

    // Due at or after the end, or before the start, is refused.
    for offset in ["8 hours", "9 hours", "-1 hour"] {
        let mut tx = audit_tx(&pool).await;
        let refused = refusal(add_shoot_need(&mut tx, shoot, "Late", "props", offset, None).await);
        assert!(
            refused.contains("shoot_needs_due_during_shoot"),
            "{offset}: {refused}"
        );
    }

    // Shortening the shoot past the lunch is refused; moving the shoot moves the lunch.
    let mut tx = audit_tx(&pool).await;
    let refused = refusal(
        sqlx::query!(
            "UPDATE appointments SET ends_at = '2027-05-01 12:00Z' WHERE pkid = $1",
            shoot
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(
        refused.contains("shoot_needs_due_during_shoot"),
        "{refused}"
    );
    drop(tx);
    let mut tx = audit_tx(&pool).await;
    sqlx::query!(
        "UPDATE appointments SET starts_at = '2027-05-02 09:00Z', ends_at = '2027-05-02 17:00Z'
          WHERE pkid = $1",
        shoot
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let mut conn = pool.acquire().await.unwrap();
    assert_eq!(
        utc(
            &mut conn,
            "SELECT due_at FROM shoot_need_times WHERE need_id = q.id",
            lunch
        )
        .await,
        "2027-05-02 13:00"
    );

    // Its workflow's steps hold: Needed can't jump to Ready.
    let mut tx = audit_tx(&pool).await;
    let refused = refusal(move_to(&mut tx, "shoot_needs", lunch, "ready").await);
    assert!(refused.contains("cannot move"), "{refused}");
    drop(tx);
    let mut tx = audit_tx(&pool).await;
    move_to(&mut tx, "shoot_needs", lunch, "arranged")
        .await
        .unwrap();
    move_to(&mut tx, "shoot_needs", lunch, "ready")
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

/// When a need is due and each stage deadline, on the primary channel's clock (Toronto).
async fn need_times(pool: &PgPool, need: Uuid) -> (String, Vec<(String, String)>) {
    let mut conn = pool.acquire().await.unwrap();
    let due = utc(
        &mut conn,
        "SELECT due_at FROM shoot_need_times WHERE need_id = q.id",
        need,
    )
    .await;
    let stages = sqlx::query!(
        r#"SELECT e.label AS "label!", to_char(e.due_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS "at!"
             FROM calendar_entries e WHERE e.kind = 'shoot_need' AND e.item_id = $1
            ORDER BY e.due_at"#,
        need
    )
    .fetch_all(&mut *conn)
    .await
    .unwrap()
    .into_iter()
    .map(|r| (r.label, r.at))
    .collect();
    (due, stages)
}

#[sqlx::test]
async fn shoot_need_deadlines_keep_their_clock_time_across_daylight_saving(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (_, channel, series) = setup(&mut tx, "Main", "America/Toronto").await;
    let video = add_video(&mut tx, series, "Ep", "2027-06-01 10:00").await;
    // Clocks spring forward in Toronto at 02:00 on 2027-03-14 and fall back on 2027-11-07.
    // A shoot at 10:00 EDT on 15 March: food is ordered 2 days ahead, at 10:00 EST on the 13th,
    // which is 49 hours earlier, not 48. Ready 30 minutes before.
    let march = add_appointment(
        &mut tx,
        video,
        "March shoot",
        "2027-03-15 14:00Z",
        "2027-03-15 20:00Z",
    )
    .await
    .unwrap();
    let food = add_shoot_need(&mut tx, march, "Lunch", "food", "0", None)
        .await
        .unwrap();
    // A rental picked up a day ahead and returned a day after (a negative T-minus), across the
    // fall-back night: 12:00 EST on 8 Nov is due; pick up by 12:00 EDT on the 1st (7 days)...
    let november = add_appointment(
        &mut tx,
        video,
        "November shoot",
        "2027-11-08 17:00Z",
        "2027-11-08 22:00Z",
    )
    .await
    .unwrap();
    let rental = add_shoot_need(&mut tx, november, "Two more lights", "rental", "0", None)
        .await
        .unwrap();
    // A need whose due clock time doesn't exist: a shoot from 00:00 EST on the spring-forward
    // night, due 2.5 hours in at 02:30, which never happens: iCalendar reads it with the offset
    // from before the jump, so 02:30 EST = 07:30 UTC.
    let night = add_appointment(
        &mut tx,
        video,
        "Night shoot",
        "2027-03-14 05:00Z",
        "2027-03-14 12:00Z",
    )
    .await
    .unwrap();
    let gap = add_shoot_need(
        &mut tx,
        night,
        "Coffee",
        "other",
        "2 hours 30 minutes",
        None,
    )
    .await
    .unwrap();
    // One whose due clock time happens twice: from 00:30 EDT on the fall-back night, due 1 hour
    // in at 01:30, the first of the two (EDT) = 05:30 UTC.
    let fall = add_appointment(
        &mut tx,
        video,
        "Fall shoot",
        "2027-11-07 04:30Z",
        "2027-11-07 10:00Z",
    )
    .await
    .unwrap();
    let twice = add_shoot_need(&mut tx, fall, "Tea", "other", "1 hour", None)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let s = |a: &str, b: &str| (a.to_string(), b.to_string());
    assert_eq!(
        need_times(&pool, food).await,
        (
            "2027-03-15 14:00".to_string(),
            vec![
                s("Lunch: Needed", "2027-03-13 15:00"),
                s("Lunch: Ordered or shopping", "2027-03-15 13:30"),
            ]
        )
    );
    assert_eq!(
        need_times(&pool, rental).await,
        (
            "2027-11-08 17:00".to_string(),
            vec![
                s("Two more lights: Needed", "2027-11-01 16:00"),
                s("Two more lights: Booked", "2027-11-07 17:00"),
                s("Two more lights: Picked up", "2027-11-09 17:00"),
            ]
        )
    );
    assert_eq!(need_times(&pool, gap).await.0, "2027-03-14 07:30");
    assert_eq!(need_times(&pool, twice).await.0, "2027-11-07 05:30");

    // Moving the primary channel to another zone moves the deadlines with its clock: the March
    // shoot is still 14:00 UTC, but "2 days before" is now counted in UTC (no clock change).
    let mut tx = audit_tx(&pool).await;
    sqlx::query!(
        "UPDATE channels SET time_zone_id = (SELECT pkid FROM time_zones WHERE code = 'UTC')
          WHERE pkid = $1",
        channel
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        need_times(&pool, food).await.1[0],
        s("Lunch: Needed", "2027-03-13 14:00")
    );
}

#[sqlx::test]
async fn a_talent_release_is_needed_before_upload_and_joins_the_releases(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (_, channel, series) = setup(&mut tx, "Main", "UTC").await;
    let video = add_video(&mut tx, series, "Ep", "2027-06-01 10:00").await;
    let shoot = add_appointment(
        &mut tx,
        video,
        "Shoot",
        "2027-05-01 09:00Z",
        "2027-05-01 12:00Z",
    )
    .await
    .unwrap();
    let ana = add_talent(&mut tx, "Ana").await;
    let booking = book_talent(&mut tx, shoot, ana).await;
    let on_youtube = publication(&mut tx, video, channel).await;
    tx.commit().await.unwrap();

    let releases = sqlx::query!(
        r#"SELECT kind AS "kind!", label AS "label!", status AS "status!",
                  to_char(due_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS "due!"
             FROM video_releases WHERE video_id = $1"#,
        video
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(releases.len(), 1);
    assert_eq!(
        (
            releases[0].kind.as_str(),
            releases[0].label.as_str(),
            releases[0].status.as_str(),
            releases[0].due.as_str()
        ),
        (
            "talent",
            "Ana (Guest), Shoot",
            "missing",
            "2027-05-01 09:00"
        )
    );

    let mut tx = audit_tx(&pool).await;
    let refused = refusal(move_to(&mut tx, "publications", on_youtube, "scheduled").await);
    assert!(refused.contains("missing or expired"), "{refused}");
    drop(tx);

    // Expired: still refused. Renewing archives the old one first: one live per booking.
    let mut tx = audit_tx(&pool).await;
    let old = file_talent_release(&mut tx, booking, Some(Utc::now() - Duration::hours(1)))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let mut tx = audit_tx(&pool).await;
    let refused = refusal(move_to(&mut tx, "publications", on_youtube, "scheduled").await);
    assert!(refused.contains("missing or expired"), "{refused}");
    drop(tx);
    let mut tx = audit_tx(&pool).await;
    let refused = refusal(file_talent_release(&mut tx, booking, None).await);
    assert!(
        refused.contains("talent_releases_one_per_booking"),
        "{refused}"
    );
    drop(tx);
    let mut tx = audit_tx(&pool).await;
    sqlx::query!(
        "UPDATE talent_releases SET archived_at = now() WHERE pkid = $1",
        old
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    file_talent_release(&mut tx, booking, None).await.unwrap();
    move_to(&mut tx, "publications", on_youtube, "scheduled")
        .await
        .unwrap();
    tx.commit().await.unwrap();

    // A release expires after it is signed.
    let mut tx = audit_tx(&pool).await;
    let refused = refusal(
        sqlx::query!(
            "UPDATE talent_releases SET expires_at = signed_at - interval '1 day'
              WHERE booking_id = $1 AND archived_at IS NULL",
            booking
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(
        refused.contains("talent_releases_expiry_after_signing"),
        "{refused}"
    );
}

#[sqlx::test]
async fn talent_taken_off_a_shoot_or_on_an_archived_shoot_needs_no_release(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (_, channel, series) = setup(&mut tx, "Main", "UTC").await;
    let video = add_video(&mut tx, series, "Ep", "2027-06-01 10:00").await;
    let shoot = add_appointment(
        &mut tx,
        video,
        "Shoot",
        "2027-05-01 09:00Z",
        "2027-05-01 12:00Z",
    )
    .await
    .unwrap();
    let cancelled = add_appointment(
        &mut tx,
        video,
        "Cancelled",
        "2027-05-02 09:00Z",
        "2027-05-02 12:00Z",
    )
    .await
    .unwrap();
    let ana = add_talent(&mut tx, "Ana").await;
    let ben = add_talent(&mut tx, "Ben").await;
    let off = book_talent(&mut tx, shoot, ana).await;
    book_talent(&mut tx, cancelled, ben).await;
    sqlx::query!(
        "UPDATE appointment_talent SET archived_at = now() WHERE pkid = $1",
        off
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query!(
        "UPDATE appointments SET archived_at = now() WHERE pkid = $1",
        cancelled
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let on_youtube = publication(&mut tx, video, channel).await;
    move_to(&mut tx, "publications", on_youtube, "scheduled")
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

#[sqlx::test]
async fn appointments_and_shoot_needs_show_on_the_calendar_and_the_problems_report(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (_, _, series) = setup(&mut tx, "Main", "UTC").await;
    // Finish in 40 days; the shoot must wrap 10 days before, but ends 35 days from now: too
    // late, and a problem already, though it is weeks away.
    let release = (Utc::now() + Duration::days(40))
        .format("%Y-%m-%d %H:%M")
        .to_string();
    let video = add_video(&mut tx, series, "Ep", &release).await;
    let late = add_appointment(&mut tx, video, "Late shoot", &at(24 * 35 - 4), &at(24 * 35))
        .await
        .unwrap();
    sqlx::query!(
        "UPDATE appointments SET needed_before = '10 days' WHERE pkid = $1",
        late
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let fine = add_appointment(
        &mut tx,
        video,
        "Early shoot",
        &at(24 * 20 - 4),
        &at(24 * 20),
    )
    .await
    .unwrap();
    // A shoot in 49 hours: food must be ordered 2 days ahead, an hour from now: a warning.
    let soon = add_appointment(&mut tx, video, "Soon", &at(49), &at(53))
        .await
        .unwrap();
    let food = add_shoot_need(&mut tx, soon, "Lunch", "food", "0", None)
        .await
        .unwrap();
    // A rental on the early shoot is due in 20 days: nothing yet.
    add_shoot_need(&mut tx, fine, "Lights", "rental", "0", None)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let rows = sqlx::query!(
        r#"SELECT problem AS "problem!", label AS "label!", severity AS "severity!"
             FROM schedule_problems
            WHERE problem IN ('appointment_late', 'shoot_need_due') ORDER BY problem"#
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let rows: Vec<_> = rows
        .into_iter()
        .map(|r| (r.problem, r.label, r.severity))
        .collect();
    let s = |t: &str| t.to_string();
    assert_eq!(
        rows,
        vec![
            (
                s("appointment_late"),
                s("Late shoot: ends after it is needed"),
                s("problem")
            ),
            (s("shoot_need_due"), s("Lunch: Needed"), s("warning")),
        ]
    );

    // Ordering the food clears its first deadline; the next (ready 30 minutes before) is
    // two days off: a warning still.
    let mut tx = audit_tx(&pool).await;
    move_to(&mut tx, "shoot_needs", food, "arranged")
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let label = sqlx::query_scalar!(
        r#"SELECT label AS "label!" FROM schedule_problems WHERE problem = 'shoot_need_due'"#
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(label, "Lunch: Ordered or shopping");

    let kinds = sqlx::query_scalar!(
        r#"SELECT kind AS "kind!" FROM calendar_entries
            WHERE video_id = $1 AND kind IN ('appointment', 'shoot_need') ORDER BY due_at"#,
        video
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        kinds,
        vec![
            "shoot_need",  // Lunch: Ordered or shopping
            "appointment", // Soon
            "shoot_need",  // Lights: Needed (7 days before the early shoot)
            "shoot_need",  // Lights: Booked
            "appointment", // Early shoot
            "shoot_need",  // Lights: Picked up (a day after)
            "appointment", // Late shoot
        ]
    );
}
