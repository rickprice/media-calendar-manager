//! After a folder is moved on the NAS, an admin changes every saved path inside it in one step.

mod common;

use axum::http::StatusCode;
use common::*;
use media_calendar_manager::folders::{self, Owner};
use sqlx::PgPool;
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

async fn move_folder(browser: &mut Browser, from: &str, to: &str) -> Page {
    submit(
        browser,
        "/admin/settings",
        "/admin/settings/move-folder",
        &[("from", from), ("to", to)],
    )
    .await
}

#[sqlx::test]
async fn moving_a_folder_changes_every_saved_path_inside_it(pool: PgPool) {
    let root = std::env::temp_dir().join(format!("mcm-move-{}", Uuid::new_v4()));
    std::fs::create_dir_all(root.join("archive/sunday-service")).unwrap();
    let root_text = root.to_str().unwrap().to_string();
    let (_, mut admin) = admin_browser(&pool, "ann").await;
    submit(
        &mut admin,
        "/admin/settings",
        "/admin/settings",
        &[("file_root", &root_text)],
    )
    .await;

    let mut tx = audit_tx(&pool).await;
    let calendar = add_calendar(&mut tx, "Main brand").await;
    folders::suggest(&mut tx, Owner::Calendar, calendar)
        .await
        .unwrap();
    let channel = add_channel(&mut tx, calendar, "YouTube main", "0", None)
        .await
        .unwrap();
    let series = add_series(&mut tx, channel, "Sunday Service", "America/Toronto")
        .await
        .unwrap();
    folders::suggest(&mut tx, Owner::Series, series)
        .await
        .unwrap();
    let other = add_series(&mut tx, channel, "Sunday Service Extra", "America/Toronto")
        .await
        .unwrap();
    folders::suggest(&mut tx, Owner::Series, other)
        .await
        .unwrap();
    let video = add_video(&mut tx, series, "Hope", "2026-12-06 10:00").await;
    folders::suggest(&mut tx, Owner::Video, video)
        .await
        .unwrap();
    sqlx::query!(
        "UPDATE videos SET project_path = folder_path || '/project/hope.kdenlive' WHERE pkid = $1",
        video
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let theme = add_asset(&mut tx, calendar, "Theme", "music").await;
    sqlx::query!(
        "UPDATE assets SET file_path = 'main-brand/sunday-service/library/theme.wav'
          WHERE pkid = $1",
        theme
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let series_folder: Option<String> =
        sqlx::query_scalar!("SELECT folder_path FROM series WHERE pkid = $1", series)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(series_folder.as_deref(), Some("main-brand/sunday-service"));

    // Not an admin: refused.
    let (_, mut plain) = plain_browser(&pool, "bob").await;
    let csrf = plain.get("/dashboard").await.csrf_token();
    let page = plain
        .post(
            "/admin/settings/move-folder",
            &[
                ("csrf_token", &csrf),
                ("from", "main-brand/sunday-service"),
                ("to", "archive/sunday-service"),
            ],
        )
        .await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);

    // The new folder must be on the NAS already, and paths must stay inside the root.
    let page = move_folder(&mut admin, "main-brand/sunday-service", "archive/nowhere").await;
    assert!(
        page.body.contains("Move the folder on the NAS first"),
        "{}",
        page.body
    );
    let page = move_folder(&mut admin, "main-brand/sunday-service", "../elsewhere").await;
    assert!(
        page.body.contains("Give folders inside the file root"),
        "{}",
        page.body
    );

    // A full path inside the root is shortened; a sibling with a longer name is left alone.
    let page = move_folder(
        &mut admin,
        &format!("{root_text}/main-brand/sunday-service/"),
        "archive/sunday-service",
    )
    .await;
    assert_eq!(
        page.location.as_deref(),
        Some("/admin/settings?moved=3"),
        "{}",
        page.body
    );
    let row = sqlx::query!(
        r#"SELECT s.folder_path AS "series_folder", o.folder_path AS "other_folder",
                  v.folder_path AS "video_folder", v.project_path, a.file_path, c.folder_path AS "calendar_folder"
             FROM series s, series o, videos v, assets a, calendars c
            WHERE s.pkid = $1 AND o.pkid = $2 AND v.pkid = $3 AND a.pkid = $4 AND c.pkid = $5"#,
        series,
        other,
        video,
        theme,
        calendar
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(row.series_folder.as_deref(), Some("archive/sunday-service"));
    assert_eq!(
        row.other_folder.as_deref(),
        Some("main-brand/sunday-service-extra")
    );
    let video_folder = row.video_folder.unwrap();
    assert!(
        video_folder.starts_with("archive/sunday-service/"),
        "{video_folder}"
    );
    assert_eq!(
        row.project_path,
        Some(format!("{video_folder}/project/hope.kdenlive"))
    );
    assert_eq!(
        row.file_path.as_deref(),
        Some("archive/sunday-service/library/theme.wav")
    );
    assert_eq!(row.calendar_folder.as_deref(), Some("main-brand"));
    let page = admin.get("/admin/settings?moved=3").await;
    assert!(page.body.contains("Moved: 3"), "{}", page.body);

    // Moving onto a folder something else already has is refused, and nothing changes.
    std::fs::create_dir_all(root.join("main-brand/sunday-service-extra")).unwrap();
    let page = move_folder(
        &mut admin,
        "archive/sunday-service",
        "main-brand/sunday-service-extra",
    )
    .await;
    assert!(page.body.contains("Nothing was changed"), "{}", page.body);
    let still: Option<String> =
        sqlx::query_scalar!("SELECT folder_path FROM series WHERE pkid = $1", series)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(still.as_deref(), Some("archive/sunday-service"));

    std::fs::remove_dir_all(&root).unwrap();
}
