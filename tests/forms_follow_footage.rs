//! Signed forms follow the footage: one release from a person or a place covers every video
//! until it expires, and a video needs one from everyone and everywhere in its own shoots and
//! in the footage it uses. Footage that says nothing of who or where shows on the Problems
//! report.

mod common;

use common::*;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

struct World {
    calendar: Uuid,
    channel: Uuid,
    series: Uuid,
}

async fn world(conn: &mut PgConnection) -> World {
    let calendar = add_calendar(conn, "Main").await;
    let channel = add_channel(conn, calendar, "YouTube", "0", None)
        .await
        .unwrap();
    let series = add_series(conn, channel, "Weekly", "UTC").await.unwrap();
    World {
        calendar,
        channel,
        series,
    }
}

async fn add_location(conn: &mut PgConnection, name: &str) -> Uuid {
    sqlx::query_scalar!(
        "INSERT INTO locations (name) VALUES ($1) RETURNING pkid",
        name
    )
    .fetch_one(conn)
    .await
    .unwrap()
}

async fn file_location_release(conn: &mut PgConnection, location: Uuid) {
    sqlx::query!(
        "INSERT INTO location_releases (location_id, holder, covers, file_url, signed_at)
         VALUES ($1, 'Pat, the owner', 'Filming inside', 'https://files.example/l.pdf',
                 now() - interval '1 day')",
        location
    )
    .execute(conn)
    .await
    .unwrap();
}

async fn use_in(conn: &mut PgConnection, video: Uuid, asset: Uuid) {
    sqlx::query!(
        "INSERT INTO video_assets (calendar_id, video_id, asset_id)
         SELECT calendar_id, pkid, $2 FROM videos WHERE pkid = $1",
        video,
        asset
    )
    .execute(conn)
    .await
    .unwrap();
}

/// What `video` needs, as (kind, label, status), sorted.
async fn needs(pool: &PgPool, video: Uuid) -> Vec<(String, String, String)> {
    let mut rows: Vec<_> = sqlx::query!(
        r#"SELECT kind AS "kind!", label AS "label!", status AS "status!"
             FROM video_releases WHERE video_id = $1"#,
        video
    )
    .fetch_all(pool)
    .await
    .unwrap()
    .into_iter()
    .map(|r| (r.kind, r.label, r.status))
    .collect();
    rows.sort();
    rows
}

fn row(kind: &str, label: &str, status: &str) -> (String, String, String) {
    (kind.into(), label.into(), status.into())
}

#[sqlx::test]
async fn one_signed_release_covers_every_video(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let w = world(&mut tx).await;
    let first = add_video(&mut tx, w.series, "Ep 1", "2099-06-01 10:00").await;
    let second = add_video(&mut tx, w.series, "Ep 2", "2099-06-08 10:00").await;
    let jane = add_talent(&mut tx, "Jane").await;
    for (video, day) in [(first, "2099-05-01"), (second, "2099-05-08")] {
        let shoot = add_appointment(
            &mut tx,
            video,
            "Shoot",
            &format!("{day} 09:00Z"),
            &format!("{day} 12:00Z"),
        )
        .await
        .unwrap();
        book_talent(&mut tx, shoot, jane).await;
    }
    let booking: Uuid = sqlx::query_scalar!(
        "SELECT pkid FROM appointment_talent WHERE talent_id = $1 LIMIT 1",
        jane
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        needs(&pool, first).await,
        [row("talent", "Jane", "missing")]
    );
    assert_eq!(
        needs(&pool, second).await,
        [row("talent", "Jane", "missing")]
    );

    let mut tx = audit_tx(&pool).await;
    file_talent_release(&mut tx, booking, None).await.unwrap();
    let on_youtube = publication(&mut tx, second, w.channel).await;
    move_to(&mut tx, "publications", on_youtube, "scheduled")
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(needs(&pool, first).await, [row("talent", "Jane", "ok")]);
    assert_eq!(needs(&pool, second).await, [row("talent", "Jane", "ok")]);
}

#[sqlx::test]
async fn footage_brings_its_people_and_place_to_every_video_using_it(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let w = world(&mut tx).await;
    let shot_for = add_video(&mut tx, w.series, "Ep 1", "2099-06-01 10:00").await;
    let reuses = add_video(&mut tx, w.series, "Best of", "2099-07-01 10:00").await;
    let cafe = add_location(&mut tx, "Cafe on King").await;
    let jane = add_talent(&mut tx, "Jane").await;
    let bob = add_talent(&mut tx, "Bob").await;
    let shoot = add_appointment(
        &mut tx,
        shot_for,
        "At the cafe",
        "2099-05-01 09:00Z",
        "2099-05-01 12:00Z",
    )
    .await
    .unwrap();
    sqlx::query!(
        "UPDATE appointments SET location_id = $2 WHERE pkid = $1",
        shoot,
        cafe
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    book_talent(&mut tx, shoot, jane).await;
    // The footage came from that shoot, and Bob walked through it too.
    let clip = add_asset(&mut tx, w.calendar, "Cafe interview", "a_roll").await;
    sqlx::query!(
        "UPDATE assets SET appointment_id = $2 WHERE pkid = $1",
        clip,
        shoot
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO asset_talent (asset_id, talent_id) VALUES ($1, $2)",
        clip,
        bob
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // Before it is used, the later video needs nothing.
    assert!(needs(&pool, reuses).await.is_empty());
    assert_eq!(
        needs(&pool, shot_for).await,
        [
            row("location", "Cafe on King", "missing"),
            row("talent", "Jane", "missing")
        ]
    );

    let mut tx = audit_tx(&pool).await;
    use_in(&mut tx, reuses, clip).await;
    tx.commit().await.unwrap();
    assert_eq!(
        needs(&pool, reuses).await,
        [
            row("location", "Cafe on King", "missing"),
            row("talent", "Bob", "missing"),
            row("talent", "Jane", "missing")
        ]
    );

    // Publishing waits for them.
    let mut tx = audit_tx(&pool).await;
    let on_youtube = publication(&mut tx, reuses, w.channel).await;
    let refused = refusal(move_to(&mut tx, "publications", on_youtube, "scheduled").await);
    assert!(refused.contains("missing or expired"), "{refused}");
    drop(tx);

    // Filed once on the person and the place, they cover both videos.
    let mut tx = audit_tx(&pool).await;
    for talent in [jane, bob] {
        sqlx::query!(
            "INSERT INTO talent_releases (talent_id, covers, file_url, signed_at)
             VALUES ($1, 'All media', 'https://files.example/t.pdf', now() - interval '1 day')",
            talent
        )
        .execute(&mut *tx)
        .await
        .unwrap();
    }
    file_location_release(&mut tx, cafe).await;
    let on_youtube = publication(&mut tx, reuses, w.channel).await;
    move_to(&mut tx, "publications", on_youtube, "scheduled")
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert!(needs(&pool, reuses).await.iter().all(|r| r.2 == "ok"));
    assert!(needs(&pool, shot_for).await.iter().all(|r| r.2 == "ok"));
}

#[sqlx::test]
async fn a_place_listed_by_hand_is_not_needed_twice(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let w = world(&mut tx).await;
    let video = add_video(&mut tx, w.series, "Ep 1", "2099-06-01 10:00").await;
    let cafe = add_location(&mut tx, "Cafe on King").await;
    let shoot = add_appointment(
        &mut tx,
        video,
        "At the cafe",
        "2099-05-01 09:00Z",
        "2099-05-01 12:00Z",
    )
    .await
    .unwrap();
    sqlx::query!(
        "UPDATE appointments SET location_id = $2 WHERE pkid = $1",
        shoot,
        cafe
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO clearance_needs (calendar_id, video_id, kind_id, name, location_id,
                                      needs_location)
         SELECT v.calendar_id, v.pkid, k.pkid, 'The cafe', $2, TRUE
           FROM videos v, clearance_kinds k WHERE v.pkid = $1 AND k.code = 'location'",
        video,
        cafe
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    file_location_release(&mut tx, cafe).await;
    tx.commit().await.unwrap();
    assert_eq!(
        needs(&pool, video).await,
        [row("location", "The cafe", "ok")]
    );
}

#[sqlx::test]
async fn a_place_marked_as_needing_no_release_holds_nothing_up(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let w = world(&mut tx).await;
    let shot_for = add_video(&mut tx, w.series, "Ep 1", "2099-06-01 10:00").await;
    let reuses = add_video(&mut tx, w.series, "Best of", "2099-07-01 10:00").await;
    let listed = add_video(&mut tx, w.series, "Listed", "2099-08-01 10:00").await;
    let office = add_location(&mut tx, "Our office").await;
    let jane = add_talent(&mut tx, "Jane").await;
    // A shoot already started there, so its missing forms are problems now.
    let shoot = add_appointment(
        &mut tx,
        shot_for,
        "At the office",
        "2020-05-01 09:00Z",
        "2020-05-01 12:00Z",
    )
    .await
    .unwrap();
    sqlx::query!(
        "UPDATE appointments SET location_id = $2 WHERE pkid = $1",
        shoot,
        office
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    book_talent(&mut tx, shoot, jane).await;
    // Another video uses footage from there, and a third lists the place by hand.
    let clip = add_asset(&mut tx, w.calendar, "Office exterior", "b_roll").await;
    sqlx::query!(
        "UPDATE assets SET location_id = $2 WHERE pkid = $1",
        clip,
        office
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    use_in(&mut tx, reuses, clip).await;
    sqlx::query!(
        "INSERT INTO clearance_needs (calendar_id, video_id, kind_id, name, location_id,
                                      needs_location)
         SELECT v.calendar_id, v.pkid, k.pkid, 'The office', $2, TRUE
           FROM videos v, clearance_kinds k WHERE v.pkid = $1 AND k.code = 'location'",
        listed,
        office
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    // An old release there has run out.
    sqlx::query!(
        "INSERT INTO location_releases (location_id, holder, covers, file_url, signed_at,
                                        expires_at)
         VALUES ($1, 'Pat', 'Filming', 'https://files.example/l.pdf',
                 now() - interval '9 days', now() - interval '1 day')",
        office
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let release_problems = || async {
        let mut rows = sqlx::query_scalar!(
            r#"SELECT label AS "label!" FROM schedule_problems
                WHERE problem IN ('release_missing', 'release_expiring')"#
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        rows.sort();
        rows
    };
    assert_eq!(
        needs(&pool, reuses).await,
        [row("location", "Our office", "expired")]
    );
    assert_eq!(release_problems().await.len(), 4);

    let mut tx = audit_tx(&pool).await;
    sqlx::query!(
        "UPDATE locations SET needs_no_release = TRUE, no_release_reason = 'We own it'
          WHERE pkid = $1",
        office
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        needs(&pool, reuses).await,
        [row("location", "Our office", "not_needed")]
    );
    assert_eq!(
        needs(&pool, listed).await,
        [row("location", "The office", "not_needed")]
    );
    // Only the person filmed there still needs a release.
    assert_eq!(release_problems().await, ["Jane: nothing signed yet"]);

    let mut tx = audit_tx(&pool).await;
    for video in [reuses, listed] {
        let on_youtube = publication(&mut tx, video, w.channel).await;
        move_to(&mut tx, "publications", on_youtube, "scheduled")
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();
    let mut tx = audit_tx(&pool).await;
    let on_youtube = publication(&mut tx, shot_for, w.channel).await;
    let refused = refusal(move_to(&mut tx, "publications", on_youtube, "scheduled").await);
    assert!(refused.contains("missing or expired"), "{refused}");
    drop(tx);

    // A reason with the mark taken off makes no sense, so the database refuses it.
    let mut tx = audit_tx(&pool).await;
    let refused = refusal(
        sqlx::query!(
            "UPDATE locations SET needs_no_release = FALSE WHERE pkid = $1",
            office
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(
        refused.contains("locations_reason_means_no_release"),
        "{refused}"
    );
}

#[sqlx::test]
async fn footage_with_no_source_is_a_problem_until_it_says(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let w = world(&mut tx).await;
    let video = add_video(&mut tx, w.series, "Ep 1", "2099-06-01 10:00").await;
    let clip = add_asset(&mut tx, w.calendar, "Sunset", "b_roll").await;
    let music = add_asset(&mut tx, w.calendar, "Theme", "music").await;
    use_in(&mut tx, video, clip).await;
    use_in(&mut tx, video, music).await;
    tx.commit().await.unwrap();

    let unsourced = || async {
        sqlx::query_scalar!(
            r#"SELECT item_id AS "item_id!" FROM schedule_problems
                WHERE problem = 'footage_unsourced' AND video_id = $1"#,
            video
        )
        .fetch_all(&pool)
        .await
        .unwrap()
    };
    assert_eq!(unsourced().await, [clip], "music isn't footage");

    // Nothing in it needs a release: no longer a problem. It can't also name a place.
    let mut tx = audit_tx(&pool).await;
    sqlx::query!(
        "UPDATE assets SET needs_no_release = TRUE WHERE pkid = $1",
        clip
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert!(unsourced().await.is_empty());

    let mut tx = audit_tx(&pool).await;
    let cafe = add_location(&mut tx, "Cafe").await;
    let refused = refusal(
        sqlx::query!(
            "UPDATE assets SET location_id = $2 WHERE pkid = $1",
            clip,
            cafe
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(
        refused.contains("assets_no_release_means_no_source"),
        "{refused}"
    );
}

#[sqlx::test]
async fn the_problems_report_names_unsourced_footage(pool: PgPool) {
    let (user, mut browser) = plain_browser(&pool, "pia").await;
    let mut tx = audit_tx(&pool).await;
    let w = world(&mut tx).await;
    let video = add_video(&mut tx, w.series, "Ep 1", "2099-06-01 10:00").await;
    let clip = add_asset(&mut tx, w.calendar, "Street scene", "b_roll").await;
    use_in(&mut tx, video, clip).await;
    grant_on_calendar(&mut tx, user, w.calendar, &["videos", "assets"], false).await;
    tx.commit().await.unwrap();

    let page = browser.get("/problems").await;
    assert!(
        page.body.contains("Footage without a source"),
        "{}",
        page.body
    );
    assert!(page.body.contains("Street scene: who and where is it?"));

    // The asset page asks who and where.
    let page = browser.get(&format!("/assets/{clip}")).await;
    assert!(page.body.contains("Who and where"), "{}", page.body);
}
