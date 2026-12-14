//! The standard NAS folders: made when the file root is saved, by "Create missing folders"
//! under Admin > Settings, and by the hourly run only when the root is in use. Folders are
//! only ever made.

mod common;

use axum::http::StatusCode;
use common::*;
use media_calendar_manager::{
    folders::{self, Owner},
    standard_folders,
};
use sqlx::PgPool;
use uuid::Uuid;

async fn submit(browser: &mut Browser, action: &str, fields: &[(&str, &str)]) -> Page {
    let csrf = browser.get("/admin/settings").await.csrf_token();
    let mut all = vec![("csrf_token", csrf.as_str())];
    all.extend_from_slice(fields);
    browser.post(action, &all).await
}

#[sqlx::test]
async fn missing_standard_folders_are_made(pool: PgPool) {
    let root = std::env::temp_dir().join(format!("mcm-standard-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let root_text = root.to_str().unwrap().to_string();
    let (_, mut admin) = admin_browser(&pool, "ann").await;

    // An empty root is left alone by the automatic run: it may be an unmounted NAS.
    let mut tx = audit_tx(&pool).await;
    sqlx::query!("UPDATE app_settings SET file_root = $1", root_text)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        standard_folders::make_missing(&pool, true).await.unwrap(),
        None
    );
    assert!(!root.join("_company").exists());

    // Saving the root makes them.
    submit(&mut admin, "/admin/settings", &[("file_root", &root_text)]).await;
    assert!(root.join("_company/paperwork/inbox").is_dir());
    assert!(root.join("_company/paperwork/forms").is_dir());
    assert!(root.join("_company/templates/kdenlive").is_dir());

    // A new calendar's folders, and a file already there, by the button.
    let mut tx = audit_tx(&pool).await;
    let calendar = add_calendar(&mut tx, "Main brand").await;
    folders::suggest(&mut tx, Owner::Calendar, calendar)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let folder: String = sqlx::query_scalar!(
        "SELECT folder_path FROM calendars WHERE pkid = $1",
        calendar
    )
    .fetch_one(&pool)
    .await
    .unwrap()
    .unwrap();
    std::fs::create_dir_all(root.join(&folder).join("inbox")).unwrap();
    std::fs::write(root.join(&folder).join("inbox/keep.txt"), b"mine").unwrap();
    let page = submit(&mut admin, "/admin/settings/make-folders", &[]).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(
        page.body.contains(&format!("{folder}/shoots")),
        "{}",
        page.body
    );
    assert!(page.body.contains(&format!("{folder}/library/")));
    assert!(!page.body.contains(&format!("<code>{folder}/inbox</code>")));
    assert!(root.join(&folder).join("paperwork/clearances").is_dir());
    assert_eq!(
        std::fs::read(root.join(&folder).join("inbox/keep.txt")).unwrap(),
        b"mine"
    );
    // Again: nothing left to make.
    let page = submit(&mut admin, "/admin/settings/make-folders", &[]).await;
    assert!(page.body.contains("already there"), "{}", page.body);
    // The automatic run, now the root is in use, has nothing to do either.
    let done = standard_folders::make_missing(&pool, true)
        .await
        .unwrap()
        .unwrap();
    assert!(done.made.is_empty() && done.failed.is_empty());

    // Only admins.
    let (_, mut dana) = plain_browser(&pool, "dana").await;
    let csrf = dana.get("/dashboard").await.csrf_token();
    let refused = dana
        .post("/admin/settings/make-folders", &[("csrf_token", &csrf)])
        .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);

    std::fs::remove_dir_all(&root).unwrap();
}
