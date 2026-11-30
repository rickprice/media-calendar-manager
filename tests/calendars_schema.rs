//! Stage 4's database rules: calendar and channel grants, auditor calendars, the same-calendar
//! keys on series, videos, segments and milestones, their workflows, no deletes, the audit
//! log's calendar, and the first rows of the problems report.

mod common;

use common::*;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

/// A calendar with a primary channel and a series: (calendar, channel, series).
async fn calendar_with_series(conn: &mut PgConnection, name: &str) -> (Uuid, Uuid, Uuid) {
    let calendar = add_calendar(conn, name).await;
    let channel = add_channel(conn, calendar, "YouTube", "UTC", "0", None)
        .await
        .unwrap();
    let series = add_series(conn, channel, "Weekly").await.unwrap();
    (calendar, channel, series)
}

/// The user's current (calendar, channel, screen, can_modify) rows.
async fn rows(
    conn: &mut PgConnection,
    user: Uuid,
) -> Vec<(Option<Uuid>, Option<Uuid>, String, bool)> {
    sqlx::query!(
        r#"SELECT calendar_id, channel_id, screen AS "screen!", bool_or(can_modify) AS "can_modify!"
             FROM effective_access WHERE user_id = $1 AND valid @> now()
            GROUP BY 1, 2, 3 ORDER BY 3"#,
        user
    )
    .fetch_all(conn)
    .await
    .unwrap()
    .into_iter()
    .map(|r| (r.calendar_id, r.channel_id, r.screen, r.can_modify))
    .collect()
}

// ===== Access =====

#[sqlx::test]
async fn a_calendar_grant_gives_its_screens_on_that_calendar_only(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let user = add_user(&mut tx, "sam").await;
    let (calendar, ..) = calendar_with_series(&mut tx, "Main").await;
    // Workflows is company-wide, so a calendar grant can't reach it.
    grant_on_calendar(&mut tx, user, calendar, &["videos", "workflows"], true).await;
    assert_eq!(
        rows(&mut tx, user).await,
        vec![(Some(calendar), None, "videos".to_string(), true)]
    );

    // An archived calendar's grants give nothing.
    sqlx::query!(
        "UPDATE calendars SET archived_at = now() WHERE pkid = $1",
        calendar
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    assert!(rows(&mut tx, user).await.is_empty());
}

#[sqlx::test]
async fn a_channel_grant_gives_its_screens_on_that_channel(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let user = add_user(&mut tx, "sam").await;
    let (calendar, channel, _) = calendar_with_series(&mut tx, "Main").await;
    grant_on_calendar(&mut tx, user, calendar, &["series"], false).await;
    let (group, role) = sqlx::query!(
        "SELECT g.group_id, g.role_id FROM calendar_grants g WHERE g.calendar_id = $1",
        calendar
    )
    .fetch_one(&mut *tx)
    .await
    .map(|r| (r.group_id, r.role_id))
    .unwrap();
    sqlx::query!(
        "INSERT INTO channel_grants (calendar_id, channel_id, group_id, role_id, starts_at)
         VALUES ($1, $2, $3, $4, now() - interval '1 hour')",
        calendar,
        channel,
        group,
        role
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let got = rows(&mut tx, user).await;
    assert!(got.contains(&(Some(calendar), Some(channel), "series".to_string(), false)));

    // The grant's calendar must be the channel's.
    let other = add_calendar(&mut tx, "Other").await;
    let role = sqlx::query_scalar!("INSERT INTO roles (name) VALUES ('Another') RETURNING pkid")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let refused = refusal(
        sqlx::query!(
            "INSERT INTO channel_grants (calendar_id, channel_id, group_id, role_id, starts_at)
             VALUES ($1, $2, $3, $4, now())",
            other,
            channel,
            group,
            role
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(
        refused.contains("channel_grants_channel_id_calendar_id_fkey"),
        "{refused}"
    );
}

#[sqlx::test]
async fn an_auditor_views_their_calendars_and_never_changes_anything(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let user = add_user(&mut tx, "aud").await;
    let assignment = add_system_role(&mut tx, user, "auditor").await;
    let (calendar, ..) = calendar_with_series(&mut tx, "Main").await;
    calendar_with_series(&mut tx, "Other").await;
    sqlx::query!(
        "INSERT INTO auditor_calendars (system_role_id, calendar_id, starts_at)
         VALUES ($1, $2, now() - interval '1 hour')",
        assignment,
        calendar
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let got = rows(&mut tx, user).await;
    assert!(!got.is_empty());
    assert!(got
        .iter()
        .all(|(cal, ch, _, modify)| *cal == Some(calendar) && ch.is_none() && !modify));
    assert!(got.iter().any(|(_, _, screen, _)| screen == "audit_log"));
    assert!(!got.iter().any(|(_, _, screen, _)| screen == "workflows"));

    // Only an auditor assignment can hold auditor calendars.
    let admin = add_user(&mut tx, "boss").await;
    let admin_role = add_system_role(&mut tx, admin, "admin").await;
    let refused = refusal(
        sqlx::query!(
            "INSERT INTO auditor_calendars (system_role_id, role, calendar_id, starts_at)
             VALUES ($1, 'admin', $2, now())",
            admin_role,
            calendar
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(refused.contains("auditor_calendars"), "{refused}");
}

// ===== Same calendar, all the way down =====

#[sqlx::test]
async fn a_video_is_always_on_its_series_calendar(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (_, _, series) = calendar_with_series(&mut tx, "Main").await;
    let (other, ..) = calendar_with_series(&mut tx, "Other").await;
    let refused = refusal(
        sqlx::query!(
            "INSERT INTO videos (calendar_id, series_id, primary_channel_id, working_title,
                                 format_id, workflow_id, state_id, release_local)
             SELECT $2, s.pkid, s.primary_channel_id, 'Stray',
                    (SELECT pkid FROM video_formats LIMIT 1), w.pkid, u.state_id, '2026-06-01 10:00'
               FROM series s, workflows w
               JOIN workflow_state_usage u ON u.workflow_id = w.pkid AND u.is_initial
              WHERE s.pkid = $1 AND w.kind = 'video' AND w.is_default",
            series,
            other
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(refused.contains("videos_series_on_calendar"), "{refused}");
}

#[sqlx::test]
async fn segments_and_milestones_stay_on_their_videos_calendar(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (_, _, series) = calendar_with_series(&mut tx, "Main").await;
    let (other, ..) = calendar_with_series(&mut tx, "Other").await;
    let video = add_video(&mut tx, series, "Ep", "2026-06-01 10:00").await;
    let mut sp = sqlx::Connection::begin(&mut *tx).await.unwrap();
    let refused = refusal(
        sqlx::query!(
            "INSERT INTO segments (calendar_id, video_id, position, kind_id, title, workflow_id, state_id)
             SELECT $2, $1, 1, (SELECT pkid FROM segment_kinds LIMIT 1), 'Intro', w.pkid, u.state_id
               FROM workflows w JOIN workflow_state_usage u ON u.workflow_id = w.pkid AND u.is_initial
              WHERE w.kind = 'segment' AND w.is_default",
            video,
            other
        )
        .execute(&mut *sp)
        .await,
    );
    assert!(refused.contains("segments_video_on_calendar"), "{refused}");
    sp.rollback().await.unwrap();
    let refused = refusal(
        sqlx::query!(
            "INSERT INTO milestones (calendar_id, video_id, name, before_finish)
             VALUES ($2, $1, 'Lock', '1 day')",
            video,
            other
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(
        refused.contains("milestones_video_on_calendar"),
        "{refused}"
    );
}

// ===== Workflows on videos and segments =====

async fn add_segment(
    conn: &mut PgConnection,
    video: Uuid,
    position: i32,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar!(
        "INSERT INTO segments (calendar_id, video_id, position, kind_id, title, workflow_id, state_id)
         SELECT v.calendar_id, v.pkid, $2::int, (SELECT pkid FROM segment_kinds WHERE code = 'main'),
                'Part ' || $2::int, w.pkid, u.state_id
           FROM videos v, workflows w
           JOIN workflow_state_usage u ON u.workflow_id = w.pkid AND u.is_initial
          WHERE v.pkid = $1 AND w.kind = 'segment' AND w.is_default
         RETURNING pkid",
        video,
        position
    )
    .fetch_one(conn)
    .await
}

#[sqlx::test]
async fn a_video_follows_a_video_workflow_one_step_at_a_time(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (_, _, series) = calendar_with_series(&mut tx, "Main").await;
    let video = add_video(&mut tx, series, "Ep", "2026-06-01 10:00").await;
    // Pitch to Published skips every stage: the step trigger refuses.
    let mut sp = sqlx::Connection::begin(&mut *tx).await.unwrap();
    let refused = refusal(
        sqlx::query!(
            "UPDATE videos SET state_id = (SELECT pkid FROM workflow_states WHERE code = 'published')
              WHERE pkid = $1",
            video
        )
        .execute(&mut *sp)
        .await,
    );
    assert!(refused.contains("cannot move"), "{refused}");
    sp.rollback().await.unwrap();
    // Green-light is a listed step.
    sqlx::query!(
        "UPDATE videos SET state_id = (SELECT pkid FROM workflow_states WHERE code = 'pre_production')
          WHERE pkid = $1",
        video
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    // A segment workflow can't run a video.
    let refused = refusal(
        sqlx::query!(
            "UPDATE videos SET workflow_id = (SELECT pkid FROM workflows WHERE kind = 'segment' AND is_default)
              WHERE pkid = $1",
            video
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(
        refused.contains("videos_workflow_id_workflow_kind_fkey"),
        "{refused}"
    );
}

#[sqlx::test]
async fn segment_positions_are_unique_among_live_segments_and_can_swap(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (_, _, series) = calendar_with_series(&mut tx, "Main").await;
    let video = add_video(&mut tx, series, "Ep", "2026-06-01 10:00").await;
    let one = add_segment(&mut tx, video, 1).await.unwrap();
    let two = add_segment(&mut tx, video, 2).await.unwrap();
    tx.commit().await.unwrap();

    // Swapping two positions in one transaction is fine: the check waits for commit.
    let mut tx = audit_tx(&pool).await;
    sqlx::query!("UPDATE segments SET position = 2 WHERE pkid = $1", one)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query!("UPDATE segments SET position = 1 WHERE pkid = $1", two)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    // Two live segments at one position are refused at commit.
    let mut tx = audit_tx(&pool).await;
    add_segment(&mut tx, video, 1).await.unwrap();
    let refused = refusal(tx.commit().await);
    assert!(refused.contains("segments_position_unique"), "{refused}");

    // An archived segment frees its position.
    let mut tx = audit_tx(&pool).await;
    sqlx::query!(
        "UPDATE segments SET archived_at = now() WHERE pkid = $1",
        one
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    add_segment(&mut tx, video, 2).await.unwrap();
    tx.commit().await.unwrap();
}

#[sqlx::test]
async fn episode_numbers_are_unique_in_a_series(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (_, _, series) = calendar_with_series(&mut tx, "Main").await;
    let one = add_video(&mut tx, series, "One", "2026-06-01 10:00").await;
    let two = add_video(&mut tx, series, "Two", "2026-06-08 10:00").await;
    sqlx::query!("UPDATE videos SET episode_number = 1 WHERE pkid = $1", one)
        .execute(&mut *tx)
        .await
        .unwrap();
    let refused = refusal(
        sqlx::query!("UPDATE videos SET episode_number = 1 WHERE pkid = $1", two)
            .execute(&mut *tx)
            .await,
    );
    assert!(refused.contains("videos_episode_unique"), "{refused}");
}

// ===== No deletes, and the audit log =====

#[sqlx::test]
async fn content_is_never_deleted_and_every_change_names_its_calendar(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (calendar, _, series) = calendar_with_series(&mut tx, "Main").await;
    let video = add_video(&mut tx, series, "Ep", "2026-06-01 10:00").await;
    tx.commit().await.unwrap();

    let logged = sqlx::query_scalar!(
        "SELECT calendar_id FROM audit_events WHERE object_id = $1 AND action = 'videos.insert'",
        video
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(logged, Some(calendar));

    for table in ["calendars", "channels", "series", "videos"] {
        let mut tx = audit_tx(&pool).await;
        let refused = refusal(
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DELETE FROM {table}")))
                .execute(&mut *tx)
                .await,
        );
        assert!(refused.contains("cannot be deleted"), "{table}: {refused}");
    }
    for table in [
        "segments",
        "milestones",
        "calendar_grants",
        "channel_grants",
        "auditor_calendars",
        "platforms",
        "video_formats",
        "segment_kinds",
    ] {
        let mut tx = audit_tx(&pool).await;
        let refused = refusal(
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!("TRUNCATE {table} CASCADE")))
                .execute(&mut *tx)
                .await,
        );
        assert!(refused.contains("cannot be deleted"), "{table}: {refused}");
    }

    // A change made without the audit context is refused.
    let refused = refusal(
        sqlx::query!(
            "UPDATE videos SET working_title = 'Sneaky' WHERE pkid = $1",
            video
        )
        .execute(&pool)
        .await,
    );
    assert!(refused.contains("no audit context"), "{refused}");
}

// ===== The problems report =====

#[sqlx::test]
async fn late_stages_and_milestones_show_as_problems_then_warnings(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (_, _, series) = calendar_with_series(&mut tx, "Main").await;
    // Released yesterday and still a pitch: the Pitch stage was due 28 days before the finish.
    let late = sqlx::query_scalar!(
        r#"SELECT to_char(now() AT TIME ZONE 'UTC' - interval '1 day', 'YYYY-MM-DD HH24:MI') AS "t!""#
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let late = add_video(&mut tx, series, "Late", &late).await;
    // Released in 40 days: Pitch is due in 12, nothing is late. A milestone due in 2 days warns;
    // one already done doesn't show.
    let soon = sqlx::query_scalar!(
        r#"SELECT to_char(now() AT TIME ZONE 'UTC' + interval '40 days', 'YYYY-MM-DD HH24:MI') AS "t!""#
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let fine = add_video(&mut tx, series, "Fine", &soon).await;
    sqlx::query!(
        "INSERT INTO milestones (calendar_id, video_id, name, before_finish, done_at)
         SELECT calendar_id, pkid, 'Script locked', interval '38 days', NULL::timestamptz FROM videos WHERE pkid = $1
         UNION ALL
         SELECT calendar_id, pkid, 'Pitched', interval '39 days', now() FROM videos WHERE pkid = $1",
        fine
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let found = sqlx::query!(
        r#"SELECT video_id AS "video_id!", problem AS "problem!", label AS "label!",
                  severity AS "severity!"
             FROM schedule_problems WHERE problem IN ('stage_due', 'milestone_due')
            ORDER BY severity, at"#
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let found: Vec<_> = found
        .into_iter()
        .map(|r| (r.video_id, r.problem, r.label, r.severity))
        .collect();
    assert_eq!(
        found,
        vec![
            (
                late,
                "stage_due".to_string(),
                "Pitch".to_string(),
                "problem".to_string()
            ),
            (
                fine,
                "milestone_due".to_string(),
                "Script locked".to_string(),
                "warning".to_string()
            ),
        ]
    );
}
