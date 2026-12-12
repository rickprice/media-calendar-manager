//! Moving an episode into another slot renumbers it, and its episode folder on the NAS is
//! renamed to match, with every saved path inside it.

mod common;

use axum::http::StatusCode;
use common::*;
use media_calendar_manager::folders::{self, Owner};
use sqlx::PgPool;
use std::path::PathBuf;
use uuid::Uuid;

async fn submit(
    browser: &mut Browser,
    page_uri: &str,
    action: &str,
    fields: &[(&str, &str)],
) -> Page {
    let csrf = browser.get(page_uri).await.csrf_token();
    let mut all = vec![("csrf_token", csrf.as_str())];
    all.extend_from_slice(fields);
    browser.post(action, &all).await
}

struct Show {
    root: PathBuf,
    series: Uuid,
    one: Uuid,
    two: Uuid,
    planner: Browser,
}

/// A file root with episodes 1 ('One') and 2 ('Two') of a series, each in its suggested
/// folder; One's folder is on the NAS with a clip that an asset points at.
async fn show(pool: &PgPool) -> Show {
    let root = std::env::temp_dir().join(format!("mcm-reorder-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let root_text = root.to_str().unwrap().to_string();
    let (_, mut admin) = admin_browser(pool, "ann").await;
    submit(
        &mut admin,
        "/admin/settings",
        "/admin/settings",
        &[("file_root", &root_text)],
    )
    .await;
    let mut tx = audit_tx(pool).await;
    let calendar = add_calendar(&mut tx, "Main brand").await;
    folders::suggest(&mut tx, Owner::Calendar, calendar)
        .await
        .unwrap();
    let channel = add_channel(&mut tx, calendar, "YouTube", "0", None)
        .await
        .unwrap();
    let series = add_series(&mut tx, channel, "Weekly", "America/Toronto")
        .await
        .unwrap();
    folders::suggest(&mut tx, Owner::Series, series)
        .await
        .unwrap();
    let one = add_video(&mut tx, series, "One", "2030-03-05 10:00").await;
    let two = add_video(&mut tx, series, "Two", "2030-03-12 10:00").await;
    for (n, id) in [(1, one), (2, two)] {
        sqlx::query!(
            "UPDATE videos SET episode_number = $2 WHERE pkid = $1",
            id,
            n
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        folders::suggest(&mut tx, Owner::Video, id).await.unwrap();
    }
    let clip = add_asset(&mut tx, calendar, "Clip", "a_roll").await;
    sqlx::query!(
        "UPDATE assets SET file_path = 'main-brand/weekly/E001/one/media/a.mp4' WHERE pkid = $1",
        clip
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    std::fs::create_dir_all(root.join("main-brand/weekly/E001/one/media")).unwrap();
    std::fs::write(root.join("main-brand/weekly/E001/one/media/a.mp4"), b"clip").unwrap();
    let mut tx = audit_tx(pool).await;
    let user = add_user(&mut tx, "pat").await;
    grant_on_calendar(&mut tx, user, calendar, &["series", "videos"], true).await;
    tx.commit().await.unwrap();
    let mut planner = Browser::new(pool).await;
    planner.sign_in("pat", GOOD_PASSWORD).await;
    Show {
        root,
        series,
        one,
        two,
        planner,
    }
}

async fn episode(pool: &PgPool, id: Uuid) -> (i32, String) {
    let r = sqlx::query!(
        r#"SELECT episode_number AS "n!", folder_path AS "folder!" FROM videos WHERE pkid = $1"#,
        id
    )
    .fetch_one(pool)
    .await
    .unwrap();
    (r.n, r.folder)
}

#[sqlx::test]
async fn a_moved_episode_takes_the_slots_number_and_its_folder_follows(pool: PgPool) {
    let mut s = show(&pool).await;
    let series_uri = format!("/series/{}", s.series);
    let page = submit(
        &mut s.planner,
        &series_uri,
        &format!("/videos/{}/move-to-slot", s.two),
        &[("target", &s.one.to_string())],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    assert_eq!(
        episode(&pool, s.two).await,
        (1, "main-brand/weekly/E001/two".to_string())
    );
    assert_eq!(
        episode(&pool, s.one).await,
        (2, "main-brand/weekly/E002/one".to_string())
    );
    // The folder on the NAS moved, and the saved path to the clip with it.
    assert!(s
        .root
        .join("main-brand/weekly/E002/one/media/a.mp4")
        .is_file());
    assert!(!s.root.join("main-brand/weekly/E001/one").exists());
    // The emptied slot folder stays.
    assert!(s.root.join("main-brand/weekly/E001").is_dir());
    let clip = sqlx::query_scalar!(
        r#"SELECT file_path AS "p!" FROM assets WHERE file_path LIKE '%a.mp4'"#
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(clip, "main-brand/weekly/E002/one/media/a.mp4");
    let page = s.planner.get(&series_uri).await;
    assert!(!page.body.contains("Folder still named"), "{}", page.body);
}

#[sqlx::test]
async fn a_project_with_full_paths_into_the_folder_stops_the_move(pool: PgPool) {
    let mut s = show(&pool).await;
    let folder = s.root.join("main-brand/weekly/E001/one");
    std::fs::create_dir_all(folder.join("project")).unwrap();
    std::fs::write(
        folder.join("project/one.kdenlive"),
        format!(
            "<mlt><producer><property name=\"resource\">{}/media/a.mp4</property></producer></mlt>",
            folder.display()
        ),
    )
    .unwrap();
    let series_uri = format!("/series/{}", s.series);
    let page = submit(
        &mut s.planner,
        &series_uri,
        &format!("/videos/{}/move-to-slot", s.two),
        &[("target", &s.one.to_string())],
    )
    .await;
    assert!(page.body.contains("full paths"), "{}", page.body);
    assert_eq!(
        episode(&pool, s.one).await,
        (1, "main-brand/weekly/E001/one".to_string())
    );
    assert_eq!(episode(&pool, s.two).await.0, 2);
    assert!(folder.join("media/a.mp4").is_file());
}

#[sqlx::test]
async fn a_folder_saved_before_slot_folders_moves_into_the_new_slot(pool: PgPool) {
    let mut s = show(&pool).await;
    let old = s.root.join("main-brand/weekly/E001_one");
    std::fs::rename(s.root.join("main-brand/weekly/E001/one"), &old).unwrap();
    let mut tx = audit_tx(&pool).await;
    media_calendar_manager::admin::settings::move_paths(
        &mut tx,
        "main-brand/weekly/E001/one",
        "main-brand/weekly/E001_one",
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let series_uri = format!("/series/{}", s.series);
    let page = s.planner.get(&series_uri).await;
    assert!(!page.body.contains("Folder still named"), "{}", page.body);
    let page = submit(
        &mut s.planner,
        &series_uri,
        &format!("/videos/{}/move-to-slot", s.one),
        &[("target", &s.two.to_string())],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    assert_eq!(
        episode(&pool, s.one).await,
        (2, "main-brand/weekly/E002/one".to_string())
    );
    assert!(s
        .root
        .join("main-brand/weekly/E002/one/media/a.mp4")
        .is_file());
    assert!(!old.exists());
}
