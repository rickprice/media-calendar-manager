//! Stage 5's database rules: assets and where they are used, publications in their video's
//! group, clearances and the check that keeps a video from being uploaded or going live while
//! a release it needs is missing or expired, and the new rows on the problems report.

mod common;

use chrono::{Duration, Utc};
use common::*;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

/// A calendar with a primary channel on UTC and a series on it.
async fn setup(conn: &mut PgConnection, name: &str) -> (Uuid, Uuid, Uuid) {
    let calendar = add_calendar(conn, name).await;
    let channel = add_channel(conn, calendar, &format!("{name} YouTube"), "0", None)
        .await
        .unwrap();
    let series = add_series(conn, channel, "Weekly", "UTC").await.unwrap();
    (calendar, channel, series)
}

/// A clock time `hours` from now, as UTC clock text for a release.
fn hours_from_now(hours: i64) -> String {
    (Utc::now() + Duration::hours(hours))
        .format("%Y-%m-%d %H:%M")
        .to_string()
}

#[sqlx::test]
async fn every_new_table_is_audited_guarded_and_never_deleted(pool: PgPool) {
    let tables = [
        "asset_kinds",
        "visibilities",
        "clearance_kinds",
        "assets",
        "video_assets",
        "segment_assets",
        "publications",
        "clearance_needs",
        "clearances",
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
        let mut tx = audit_tx(&pool).await;
        let refused = refusal(
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!("TRUNCATE {table} CASCADE")))
                .execute(&mut *tx)
                .await,
        );
        assert!(refused.contains("cannot be deleted"), "{table}: {refused}");
    }
    for table in ["assets", "publications"] {
        let steps = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM pg_trigger
                WHERE tgrelid = $1::text::regclass AND tgname = 'workflow_step'"#,
            table
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(steps, 1, "{table} is not under workflow control");
    }
}

#[sqlx::test]
async fn changes_are_logged_on_the_calendar_they_belong_to(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (calendar, channel, series) = setup(&mut tx, "Main").await;
    let video = add_video(&mut tx, series, "Ep", "2026-06-10 10:00").await;
    let asset = add_asset(&mut tx, calendar, "Logo", "graphic").await;
    let need = add_clearance_need(&mut tx, video, "Chapter 1", "content").await;
    file_clearance(&mut tx, need, None).await.unwrap();
    let on_youtube = publication(&mut tx, video, channel).await;
    tx.commit().await.unwrap();
    for (table, id) in [
        ("assets", asset),
        ("publications", on_youtube),
        ("clearance_needs", need),
    ] {
        let logged = sqlx::query_scalar!(
            "SELECT calendar_id FROM audit_events WHERE object_type = $1 AND object_id = $2",
            table,
            id
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(logged, Some(calendar), "{table}");
    }
    let clearance_logged = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM audit_events
            WHERE object_type = 'clearances' AND calendar_id = $1"#,
        calendar
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(clearance_logged, 1);
}

// ===== Assets =====

#[sqlx::test]
async fn a_video_only_uses_assets_from_its_own_calendar(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (calendar, _, series) = setup(&mut tx, "Main").await;
    let (other, _, _) = setup(&mut tx, "Other").await;
    let video = add_video(&mut tx, series, "Ep", "2026-06-10 10:00").await;
    let ours = add_asset(&mut tx, calendar, "Intro music", "music").await;
    let theirs = add_asset(&mut tx, other, "Their logo", "graphic").await;
    let segment = sqlx::query_scalar!(
        "INSERT INTO segments (calendar_id, video_id, position, kind_id, title, workflow_id, state_id)
         SELECT v.calendar_id, v.pkid, 1, (SELECT pkid FROM segment_kinds WHERE code = 'intro'),
                'Intro', w.pkid, u.state_id
           FROM videos v, workflows w
           JOIN workflow_state_usage u ON u.workflow_id = w.pkid AND u.is_initial
          WHERE v.pkid = $1 AND w.kind = 'segment' AND w.is_default
         RETURNING pkid",
        video
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let use_in_video = |asset: Uuid, calendar: Uuid, before: &'static str| {
        sqlx::query!(
            "INSERT INTO video_assets (calendar_id, video_id, asset_id, needed_before)
             VALUES ($1, $2, $3, $4::text::interval)",
            calendar,
            video,
            asset,
            before
        )
    };
    let mut tx = audit_tx(&pool).await;
    use_in_video(ours, calendar, "2 days")
        .execute(&mut *tx)
        .await
        .unwrap();
    // The same asset twice on one video.
    let refused = refusal(
        use_in_video(ours, calendar, "1 day")
            .execute(&mut *tx)
            .await,
    );
    assert!(refused.contains("video_assets_unique"), "{refused}");
    // Another calendar's asset, whichever calendar the row claims.
    for claimed in [calendar, other] {
        let mut tx = audit_tx(&pool).await;
        let refused = refusal(use_in_video(theirs, claimed, "0").execute(&mut *tx).await);
        assert!(refused.contains("_on_calendar"), "{refused}");
    }
    // Needed after the finish.
    let mut tx = audit_tx(&pool).await;
    let refused = refusal(
        use_in_video(ours, calendar, "-1 day")
            .execute(&mut *tx)
            .await,
    );
    assert!(
        refused.contains("video_assets_needed_before_ok"),
        "{refused}"
    );
    // A segment can't use another calendar's asset either.
    let mut tx = audit_tx(&pool).await;
    let refused = refusal(
        sqlx::query!(
            "INSERT INTO segment_assets (calendar_id, segment_id, asset_id, position) VALUES ($1, $2, $3, 1)",
            calendar,
            segment,
            theirs
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(
        refused.contains("segment_assets_asset_on_calendar"),
        "{refused}"
    );
}

#[sqlx::test]
async fn licence_terms_and_expiry_need_a_source(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (calendar, _, _) = setup(&mut tx, "Main").await;
    let asset = add_asset(&mut tx, calendar, "Stock clip", "stock").await;
    tx.commit().await.unwrap();
    let mut tx = audit_tx(&pool).await;
    let refused = refusal(
        sqlx::query!(
            "UPDATE assets SET license_expires_at = now() + interval '1 year' WHERE pkid = $1",
            asset
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(refused.contains("assets_license_has_source"), "{refused}");
    let mut tx = audit_tx(&pool).await;
    sqlx::query!(
        "UPDATE assets SET license_source = 'Stock library', license_terms = 'Web only',
                           license_expires_at = now() + interval '1 year'
          WHERE pkid = $1",
        asset
    )
    .execute(&mut *tx)
    .await
    .unwrap();
}

// ===== Publications =====

#[sqlx::test]
async fn an_archived_publication_leaves_its_group_and_a_live_one_cannot(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (_, channel, series) = setup(&mut tx, "Main").await;
    let video = add_video(&mut tx, series, "Ep", "2026-06-10 10:00").await;
    let on_youtube = publication(&mut tx, video, channel).await;
    tx.commit().await.unwrap();
    let mut tx = audit_tx(&pool).await;
    let refused = refusal(
        sqlx::query!(
            "UPDATE publications SET archived_at = now() WHERE pkid = $1",
            on_youtube
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(
        refused.contains("publications_group_while_live"),
        "{refused}"
    );
    let mut tx = audit_tx(&pool).await;
    let refused = refusal(
        sqlx::query!(
            "UPDATE publications SET primary_channel_id = NULL WHERE pkid = $1",
            on_youtube
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(
        refused.contains("publications_group_while_live"),
        "{refused}"
    );
    // Adding Drafts again adds nothing: one live publication per channel.
    let mut tx = audit_tx(&pool).await;
    let added = media_calendar_manager::planning::publications::add_drafts(&mut tx, &[video])
        .await
        .unwrap();
    assert_eq!(added, 0);
}

#[sqlx::test]
async fn publications_follow_their_workflow(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (_, channel, series) = setup(&mut tx, "Main").await;
    let video = add_video(&mut tx, series, "Ep", "2026-06-10 10:00").await;
    let on_youtube = publication(&mut tx, video, channel).await;
    tx.commit().await.unwrap();
    // Draft can't jump straight to Live.
    let mut tx = audit_tx(&pool).await;
    let refused = refusal(move_to(&mut tx, "publications", on_youtube, "published").await);
    assert!(refused.contains("cannot move"), "{refused}");
    let mut tx = audit_tx(&pool).await;
    move_to(&mut tx, "publications", on_youtube, "scheduled")
        .await
        .unwrap();
    move_to(&mut tx, "publications", on_youtube, "published")
        .await
        .unwrap();
}

// ===== Releases =====

#[sqlx::test]
async fn a_video_cannot_be_uploaded_or_go_live_while_a_clearance_is_missing_or_expired(
    pool: PgPool,
) {
    let mut tx = audit_tx(&pool).await;
    let (calendar, channel, series) = setup(&mut tx, "Main").await;
    let follower = add_channel(&mut tx, calendar, "Facebook", "0", Some((channel, "0")))
        .await
        .unwrap();
    let video = add_video(&mut tx, series, "Ep", "2026-06-10 10:00").await;
    let need = add_clearance_need(&mut tx, video, "Chapter 1 of the book", "content").await;
    let on_youtube = publication(&mut tx, video, channel).await;
    let on_facebook = publication(&mut tx, video, follower).await;
    tx.commit().await.unwrap();

    // Missing: no channel can be uploaded to, but skipping is fine.
    for publication in [on_youtube, on_facebook] {
        let mut tx = audit_tx(&pool).await;
        let refused = refusal(move_to(&mut tx, "publications", publication, "scheduled").await);
        assert!(
            refused.contains("a release this video needs is missing or expired"),
            "{refused}"
        );
    }
    let mut tx = audit_tx(&pool).await;
    move_to(&mut tx, "publications", on_facebook, "not_needed")
        .await
        .unwrap();
    tx.commit().await.unwrap();

    // Expired: still refused.
    let mut tx = audit_tx(&pool).await;
    let expired = file_clearance(&mut tx, need, Some(Utc::now() - Duration::hours(1)))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let mut tx = audit_tx(&pool).await;
    let refused = refusal(move_to(&mut tx, "publications", on_youtube, "scheduled").await);
    assert!(refused.contains("missing or expired"), "{refused}");

    // A renewal: archive the old one, file the new; then it can be uploaded and go live.
    let mut tx = audit_tx(&pool).await;
    sqlx::query!(
        "UPDATE clearances SET archived_at = now() WHERE pkid = $1",
        expired
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    file_clearance(&mut tx, need, Some(Utc::now() + Duration::days(365)))
        .await
        .unwrap();
    move_to(&mut tx, "publications", on_youtube, "scheduled")
        .await
        .unwrap();
    move_to(&mut tx, "publications", on_youtube, "published")
        .await
        .unwrap();
    tx.commit().await.unwrap();

    // A new need holds the other channel up again, until it is no longer needed.
    let mut tx = audit_tx(&pool).await;
    let second = add_clearance_need(&mut tx, video, "Cafe on King St", "location").await;
    move_to(&mut tx, "publications", on_facebook, "planned")
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let mut tx = audit_tx(&pool).await;
    let refused = refusal(move_to(&mut tx, "publications", on_facebook, "scheduled").await);
    assert!(refused.contains("missing or expired"), "{refused}");
    let mut tx = audit_tx(&pool).await;
    sqlx::query!(
        "UPDATE clearance_needs SET archived_at = now() WHERE pkid = $1",
        second
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    move_to(&mut tx, "publications", on_facebook, "scheduled")
        .await
        .unwrap();
}

#[sqlx::test]
async fn one_signed_clearance_per_need_signed_before_it_expires_on_its_calendar(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (_, _, series) = setup(&mut tx, "Main").await;
    let (other, _, _) = setup(&mut tx, "Other").await;
    let video = add_video(&mut tx, series, "Ep", "2026-06-10 10:00").await;
    let need = add_clearance_need(&mut tx, video, "Chapter 1", "content").await;
    file_clearance(&mut tx, need, None).await.unwrap();
    tx.commit().await.unwrap();

    let mut tx = audit_tx(&pool).await;
    let refused = refusal(file_clearance(&mut tx, need, None).await);
    assert!(refused.contains("clearances_one_per_need"), "{refused}");

    // A place's release is filed on the place, never as a clearance of one video.
    let mut tx = audit_tx(&pool).await;
    let cafe = add_clearance_need(&mut tx, video, "Cafe", "location").await;
    let refused = refusal(file_clearance(&mut tx, cafe, None).await);
    assert!(refused.contains("clearances_need_kind"), "{refused}");

    let mut tx = audit_tx(&pool).await;
    let refused = refusal(
        sqlx::query!(
            "UPDATE clearances SET expires_at = signed_at - interval '1 day' WHERE need_id = $1",
            need
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(
        refused.contains("clearances_expiry_after_signing"),
        "{refused}"
    );

    let mut tx = audit_tx(&pool).await;
    let refused = refusal(
        sqlx::query!(
            "UPDATE clearances SET calendar_id = $2 WHERE need_id = $1",
            need,
            other
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(refused.contains("clearances_need_on_calendar"), "{refused}");

    // Two needs of the same name on one video.
    let mut tx = audit_tx(&pool).await;
    let refused = refusal(
        sqlx::query!(
            "INSERT INTO clearance_needs (calendar_id, video_id, kind_id, name, location_id,
                                          needs_location)
             SELECT calendar_id, video_id, kind_id, upper(name), location_id, needs_location
               FROM clearance_needs WHERE pkid = $1",
            need
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(refused.contains("clearance_needs_name_unique"), "{refused}");
}

// ===== The problems report =====

#[sqlx::test]
async fn assets_uploads_and_releases_show_on_the_problems_report(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (calendar, channel, series) = setup(&mut tx, "Main").await;
    // Released in two days: within the three-day warning window, nothing late yet.
    let soon = add_video(&mut tx, series, "Soon", &hours_from_now(48)).await;
    // Released a day ago: everything still open on it is a problem.
    let late = add_video(&mut tx, series, "Late", &hours_from_now(-24)).await;
    // Far off: nothing shows.
    let later = add_video(&mut tx, series, "Later", &hours_from_now(24 * 30)).await;
    let music = add_asset(&mut tx, calendar, "Music bed", "music").await;
    for video in [soon, late, later] {
        sqlx::query!(
            "INSERT INTO video_assets (calendar_id, video_id, asset_id) VALUES ($1, $2, $3)",
            calendar,
            video,
            music
        )
        .execute(&mut *tx)
        .await
        .unwrap();
    }
    add_clearance_need(&mut tx, soon, "Cafe", "location").await;
    let expiring = add_clearance_need(&mut tx, later, "Book", "content").await;
    file_clearance(&mut tx, expiring, Some(Utc::now() + Duration::days(10)))
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let rows = sqlx::query!(
        r#"SELECT video_id AS "video_id!", problem AS "problem!", label AS "label!",
                  severity AS "severity!"
             FROM schedule_problems
            WHERE problem IN ('asset_due', 'upload_due', 'release_missing', 'release_expiring')
            ORDER BY problem, severity"#
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let rows: Vec<_> = rows
        .into_iter()
        .map(|r| (r.problem, r.video_id, r.label, r.severity))
        .collect();
    let s = |t: &str| t.to_string();
    assert_eq!(
        rows,
        vec![
            (s("asset_due"), late, s("Music bed: Needed"), s("problem")),
            (s("asset_due"), soon, s("Music bed: Needed"), s("warning")),
            (
                s("release_expiring"),
                later,
                s("Book: expires"),
                s("warning")
            ),
            (
                s("release_missing"),
                soon,
                s("Cafe: nothing signed yet"),
                s("warning")
            ),
            (
                s("upload_due"),
                late,
                s("Main YouTube: not uploaded yet"),
                s("problem")
            ),
            (
                s("upload_due"),
                soon,
                s("Main YouTube: not uploaded yet"),
                s("warning")
            ),
        ]
    );

    // Ready assets and uploaded publications drop off.
    let mut tx = audit_tx(&pool).await;
    move_to(&mut tx, "assets", music, "ready").await.unwrap();
    let on_youtube = publication(&mut tx, late, channel).await;
    move_to(&mut tx, "publications", on_youtube, "scheduled")
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let left = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM schedule_problems
            WHERE problem IN ('asset_due', 'upload_due') AND video_id = $1"#,
        late
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(left, 0);
}

#[sqlx::test]
async fn each_asset_has_its_own_place_in_a_segment(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let (calendar, _, series) = setup(&mut tx, "Main").await;
    let video = add_video(&mut tx, series, "Ep", "2026-06-10 10:00").await;
    let one = add_asset(&mut tx, calendar, "Church outside", "b_roll").await;
    let two = add_asset(&mut tx, calendar, "Candles", "b_roll").await;
    let segment = sqlx::query_scalar!(
        "INSERT INTO segments (calendar_id, video_id, position, kind_id, title, workflow_id, state_id)
         SELECT v.calendar_id, v.pkid, 1, (SELECT pkid FROM segment_kinds WHERE code = 'intro'),
                'Intro', w.pkid, u.state_id
           FROM videos v, workflows w
           JOIN workflow_state_usage u ON u.workflow_id = w.pkid AND u.is_initial
          WHERE v.pkid = $1 AND w.kind = 'segment' AND w.is_default
         RETURNING pkid",
        video
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let use_at = |asset: Uuid, position: i32| {
        sqlx::query_scalar!(
            "INSERT INTO segment_assets (calendar_id, segment_id, asset_id, position)
             VALUES ($1, $2, $3, $4) RETURNING pkid",
            calendar,
            segment,
            asset,
            position
        )
    };

    // Places start at 1.
    let mut tx = audit_tx(&pool).await;
    let refused = refusal(use_at(one, 0).fetch_one(&mut *tx).await);
    assert!(refused.contains("segment_assets_position_ok"), "{refused}");

    // Two live uses can't share a place (checked when the change is saved).
    let mut tx = audit_tx(&pool).await;
    let first = use_at(one, 1).fetch_one(&mut *tx).await.unwrap();
    use_at(two, 1).fetch_one(&mut *tx).await.unwrap();
    let refused = refusal(tx.commit().await);
    assert!(
        refused.contains("segment_assets_position_unique"),
        "{refused}"
    );

    // Swapping two places in one change is fine.
    let mut tx = audit_tx(&pool).await;
    let first = use_at(one, 1).fetch_one(&mut *tx).await.unwrap_or(first);
    let second = use_at(two, 2).fetch_one(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    let mut tx = audit_tx(&pool).await;
    for (id, place) in [(first, 2), (second, 1)] {
        sqlx::query!(
            "UPDATE segment_assets SET position = $2 WHERE pkid = $1",
            id,
            place
        )
        .execute(&mut *tx)
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();

    // An archived use gives up its place.
    let mut tx = audit_tx(&pool).await;
    sqlx::query!(
        "UPDATE segment_assets SET archived_at = now() WHERE pkid = $1",
        second
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    use_at(two, 1).fetch_one(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
}
