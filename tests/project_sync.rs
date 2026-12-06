//! Kdenlive projects stay in step: a sync reads the files on a video's timeline, records them
//! as the video's assets (adding assets for new files on the NAS), ends the uses the project
//! dropped, warns about files outside the file root and about a project it can't read, writes
//! nothing when nothing changed, and "Sync from Kdenlive now" needs Assets insert.

mod common;

use axum::http::StatusCode;
use common::*;
use media_calendar_manager::project_sync::{self, Outcome, Synced};
use sqlx::PgPool;
use uuid::Uuid;

const PROJECT: &str = "main-brand/show/E01/project/show_E01.kdenlive";

/// A project whose timeline plays `timeline` and whose bin also holds `bin-only.mov`.
fn project(timeline: &[&str]) -> String {
    let mut chains = String::new();
    let mut entries = String::new();
    for (i, file) in timeline.iter().enumerate() {
        chains.push_str(&format!(
            r#"<chain id="t{i}"><property name="resource">{file}</property><property name="mlt_service">avformat-novalidate</property></chain>"#
        ));
        entries.push_str(&format!(r#"<entry producer="t{i}"/>"#));
    }
    format!(
        r#"<?xml version='1.0' encoding='utf-8'?>
<mlt LC_NUMERIC="C" producer="main_bin" version="7.38.0">
 <chain id="b0"><property name="resource">../media/footage/bin-only.mov</property></chain>
 {chains}
 <producer id="black"><property name="resource">black</property><property name="mlt_service">color</property></producer>
 <playlist id="main_bin"><entry producer="b0"/></playlist>
 <playlist id="playlist0">{entries}</playlist>
 <tractor id="tractor0"><track producer="black"/><track producer="playlist0"/></tractor>
</mlt>"#
    )
}

fn write_project(root: &std::path::Path, xml: &str) {
    let file = root.join(PROJECT);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, xml).unwrap();
}

async fn sync(pool: &PgPool, video: Uuid) -> Outcome {
    project_sync::sync_video(pool, None, &meta(), video)
        .await
        .unwrap()
}

/// The video's live uses, by file, and whether the sync added each. `COLLATE "C"` keeps this
/// order the same regardless of the test database's own locale (a case-insensitive one sorts
/// "Thumbnail" after "main-brand/...", a byte-order one sorts it first).
async fn uses(pool: &PgPool, video: Uuid) -> Vec<(String, bool)> {
    sqlx::query!(
        r#"SELECT coalesce(a.file_path, a.name) AS "file!", va.from_project
             FROM video_assets va JOIN assets a ON a.pkid = va.asset_id
            WHERE va.video_id = $1 AND va.archived_at IS NULL
            ORDER BY coalesce(a.file_path, a.name) COLLATE "C""#,
        video
    )
    .fetch_all(pool)
    .await
    .unwrap()
    .into_iter()
    .map(|r| (r.file, r.from_project))
    .collect()
}

async fn problems(pool: &PgPool, video: Uuid) -> Vec<(String, String, String)> {
    sqlx::query!(
        r#"SELECT problem AS "problem!", severity AS "severity!", label AS "label!"
             FROM project_warnings
            WHERE video_id = $1
            ORDER BY problem COLLATE "C", label COLLATE "C""#,
        video
    )
    .fetch_all(pool)
    .await
    .unwrap()
    .into_iter()
    .map(|r| (r.problem, r.severity, r.label))
    .collect()
}

async fn audit_rows(pool: &PgPool) -> i64 {
    sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM audit_events"#)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test]
async fn the_database_follows_the_kdenlive_project(pool: PgPool) {
    let root = std::env::temp_dir().join(format!("mcm-sync-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let root_text = root.to_str().unwrap().to_string();
    let full = |rel: &str| format!("{root_text}/{rel}");

    let mut tx = audit_tx(&pool).await;
    sqlx::query!("UPDATE app_settings SET file_root = $1", root_text)
        .execute(&mut *tx)
        .await
        .unwrap();
    let calendar = add_calendar(&mut tx, "Main brand").await;
    let channel = add_channel(&mut tx, calendar, "YouTube main", "0", None)
        .await
        .unwrap();
    let series = add_series(&mut tx, channel, "Show", "America/Toronto")
        .await
        .unwrap();
    let video = add_video(&mut tx, series, "Episode 1", "2026-12-06 10:00").await;
    sqlx::query!(
        "UPDATE videos SET project_path = $2 WHERE pkid = $1",
        video,
        PROJECT
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    // The theme is in the library already; the thumbnail was added by hand.
    let theme = add_asset(&mut tx, calendar, "Theme", "music").await;
    sqlx::query!(
        "UPDATE assets SET file_path = 'main-brand/library/music/theme.wav' WHERE pkid = $1",
        theme
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let thumb = add_asset(&mut tx, calendar, "Thumbnail", "thumbnail").await;
    sqlx::query!(
        "INSERT INTO video_assets (calendar_id, video_id, asset_id) VALUES ($1, $2, $3)",
        calendar,
        video,
        thumb
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    // The scanner found the B-roll clip already.
    sqlx::query!(
        "INSERT INTO found_files (calendar_id, path, size_bytes, modified_at)
         VALUES ($1, 'main-brand/show/E01/media/footage/b.mov', 1, now())",
        calendar
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // A missing project is a warning, not a failure.
    match sync(&pool, video).await {
        Outcome::Unreadable(why) => assert!(why.contains("Couldn't read"), "{why}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(problems(&pool, video).await[0].0, "project_unreadable");
    assert_eq!(problems(&pool, video).await[0].1, "warning");

    let first = project(&[
        &full("main-brand/library/music/theme.wav"),
        "../media/footage/b.mov",
        "/home/ed/Downloads/x.mov",
        "/home/ed/Downloads/x.mov",
    ]);
    write_project(&root, &first);
    assert_eq!(
        sync(&pool, video).await,
        Outcome::Synced(Synced {
            added: 2,
            ended: 0,
            new_assets: 1,
            outside: 1
        })
    );
    assert_eq!(
        uses(&pool, video).await,
        vec![
            ("Thumbnail".to_string(), false),
            ("main-brand/library/music/theme.wav".to_string(), true),
            ("main-brand/show/E01/media/footage/b.mov".to_string(), true),
        ]
    );
    // The new asset is named after its file, its kind from its folder, and the find is added.
    let new = sqlx::query!(
        r#"SELECT a.name, k.code AS kind, f.asset_id IS NOT NULL AS "found_added!"
             FROM assets a JOIN asset_kinds k ON k.pkid = a.kind_id
             JOIN found_files f ON f.path = a.file_path
            WHERE a.file_path = 'main-brand/show/E01/media/footage/b.mov'"#
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((new.name.as_str(), new.kind.as_str()), ("b", "b_roll"));
    assert!(new.found_added);
    assert_eq!(
        problems(&pool, video).await,
        vec![(
            "outside_file".to_string(),
            "warning".to_string(),
            "/home/ed/Downloads/x.mov: outside the file root".to_string()
        )]
    );

    // Nothing changed: nothing written.
    let before = audit_rows(&pool).await;
    assert_eq!(
        sync(&pool, video).await,
        Outcome::Synced(Synced {
            outside: 1,
            ..Synced::default()
        })
    );
    assert_eq!(audit_rows(&pool).await, before);

    // The editor drops the B-roll and the stray file: those uses end, the hand-added one stays.
    write_project(
        &root,
        &project(&[&full("main-brand/library/music/theme.wav")]),
    );
    assert_eq!(
        sync(&pool, video).await,
        Outcome::Synced(Synced {
            ended: 1,
            ..Synced::default()
        })
    );
    assert_eq!(
        uses(&pool, video).await,
        vec![
            ("Thumbnail".to_string(), false),
            ("main-brand/library/music/theme.wav".to_string(), true),
        ]
    );
    assert!(problems(&pool, video).await.is_empty());

    // A broken project keeps the last good uses; fixing it clears the warning.
    write_project(&root, "this is not a project");
    assert!(matches!(sync(&pool, video).await, Outcome::Unreadable(_)));
    assert_eq!(uses(&pool, video).await.len(), 2);
    assert_eq!(problems(&pool, video).await.len(), 1);
    write_project(&root, &first);
    assert!(matches!(sync(&pool, video).await, Outcome::Synced(_)));
    assert_eq!(uses(&pool, video).await.len(), 3);
    assert_eq!(problems(&pool, video).await[0].0, "outside_file");

    // The button: Videos alone isn't enough; Assets insert is.
    let (viewer, mut browser) = plain_browser(&pool, "vic").await;
    let (editor, mut editing) = plain_browser(&pool, "eve").await;
    let mut tx = audit_tx(&pool).await;
    grant_on_calendar(&mut tx, viewer, calendar, &["videos", "assets"], false).await;
    grant_on_calendar(&mut tx, editor, calendar, &["videos", "assets"], true).await;
    tx.commit().await.unwrap();
    let page = browser.get(&format!("/videos/{video}")).await;
    assert!(page.body.contains("/home/ed/Downloads/x.mov"));
    assert!(!page.body.contains("Sync from Kdenlive now"));
    let csrf = page.csrf_token();
    let page = browser
        .post(
            &format!("/videos/{video}/sync-project"),
            &[("csrf_token", &csrf)],
        )
        .await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);
    let page = editing.get(&format!("/videos/{video}")).await;
    assert!(page.body.contains("Sync from Kdenlive now"));
    let csrf = page.csrf_token();
    let page = editing
        .post(
            &format!("/videos/{video}/sync-project"),
            &[("csrf_token", &csrf)],
        )
        .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER);
    // And the Problems report lists it.
    let page = editing.get("/problems").await;
    assert!(
        page.body
            .contains("/home/ed/Downloads/x.mov: outside the file root"),
        "{}",
        page.body
    );

    std::fs::remove_dir_all(&root).ok();
}

#[sqlx::test]
async fn a_segment_use_counts_as_recorded(pool: PgPool) {
    let root = std::env::temp_dir().join(format!("mcm-sync-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let root_text = root.to_str().unwrap().to_string();

    let mut tx = audit_tx(&pool).await;
    sqlx::query!("UPDATE app_settings SET file_root = $1", root_text)
        .execute(&mut *tx)
        .await
        .unwrap();
    let calendar = add_calendar(&mut tx, "Main brand").await;
    let channel = add_channel(&mut tx, calendar, "YouTube main", "0", None)
        .await
        .unwrap();
    let series = add_series(&mut tx, channel, "Show", "America/Toronto")
        .await
        .unwrap();
    let video = add_video(&mut tx, series, "Episode 1", "2026-12-06 10:00").await;
    sqlx::query!(
        "UPDATE videos SET project_path = $2 WHERE pkid = $1",
        video,
        PROJECT
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let theme = add_asset(&mut tx, calendar, "Theme", "music").await;
    sqlx::query!(
        "UPDATE assets SET file_path = 'main-brand/library/music/theme.wav' WHERE pkid = $1",
        theme
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO segments (calendar_id, video_id, position, kind_id, title, workflow_id, state_id)
         SELECT $1, $2, 1, (SELECT pkid FROM segment_kinds WHERE code = 'main'), 'Intro',
                w.pkid, u.state_id
           FROM workflows w JOIN workflow_state_usage u ON u.workflow_id = w.pkid AND u.is_initial
          WHERE w.kind = 'segment' AND w.is_default",
        calendar,
        video
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO segment_assets (calendar_id, segment_id, asset_id, position)
         SELECT $1, pkid, $3, 1 FROM segments WHERE video_id = $2",
        calendar,
        video,
        theme
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();

    write_project(
        &root,
        &project(&[&format!("{root_text}/main-brand/library/music/theme.wav")]),
    );
    assert_eq!(sync(&pool, video).await, Outcome::Synced(Synced::default()));
    assert!(uses(&pool, video).await.is_empty());
    std::fs::remove_dir_all(&root).ok();
}
