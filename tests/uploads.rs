//! Uploads from the browser (a phone, mostly): the file lands on the NAS in the record's
//! folder, never over a file already there, and becomes the record's file in an audited
//! change. Only people who may change the record can upload, with the page's CSRF token.

mod common;

use axum::{
    body::Body,
    http::{header, Request, StatusCode},
};
use common::*;
use sqlx::PgPool;
use uuid::Uuid;

const BOUNDARY: &str = "----mcm-test-boundary";

/// Posts an upload form the way a browser does: the token first, then the file.
async fn upload(browser: &mut Browser, action: &str, csrf: &str, name: &str, bytes: &[u8]) -> Page {
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"csrf_token\"\r\n\r\n{csrf}\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\n\
             Content-Type: application/octet-stream\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    browser
        .send(
            Request::builder()
                .method("POST")
                .uri(action)
                .header(
                    header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={BOUNDARY}"),
                )
                .body(Body::from(body))
                .unwrap(),
        )
        .await
}

fn share() -> std::path::PathBuf {
    let base = std::env::temp_dir().join(format!("mcm-upload-{}", Uuid::new_v4()));
    std::fs::create_dir_all(base.join("root")).unwrap();
    base
}

async fn set_root(pool: &PgPool, root: &std::path::Path) {
    let mut tx = audit_tx(pool).await;
    sqlx::query!(
        "UPDATE app_settings SET file_root = $1",
        root.to_str().unwrap()
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

fn files_in(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .map(|d| {
            d.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

#[sqlx::test]
async fn a_phone_photo_becomes_the_assets_file(pool: PgPool) {
    let base = share();
    let root = base.join("root");
    set_root(&pool, &root).await;

    let (dana, mut browser) = plain_browser(&pool, "dana").await;
    let (_, mut viewer) = plain_browser(&pool, "vic").await;
    let mut tx = audit_tx(&pool).await;
    let main = add_calendar(&mut tx, "Main").await;
    sqlx::query!(
        "UPDATE calendars SET folder_path = 'main' WHERE pkid = $1",
        main
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let vic: Uuid = sqlx::query_scalar!("SELECT pkid FROM users WHERE login_name = 'vic'")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    grant_on_calendar(&mut tx, dana, main, &["assets"], true).await;
    grant_on_calendar(&mut tx, vic, main, &["assets"], false).await;
    let asset = add_asset(&mut tx, main, "Opening still", "music").await;
    tx.commit().await.unwrap();
    let page_uri = format!("/assets/{asset}");
    let action = format!("/assets/{asset}/upload");
    let folder = root.join("main/library/music");

    // The page offers the upload to someone who can change the asset, not to a viewer.
    let page = browser.get(&page_uri).await;
    assert!(page.body.contains(&action), "{}", page.body);
    assert!(page.body.contains(r#"type="file""#));
    let seen = viewer.get(&page_uri).await;
    assert_eq!(seen.status, StatusCode::OK);
    assert!(!seen.body.contains(&action));

    // A viewer is refused, and nothing is written.
    let csrf = seen.csrf_token();
    let page = upload(&mut viewer, &action, &csrf, "x.jpg", b"x").await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);
    // A wrong token is refused before anything is written.
    let page = upload(&mut browser, &action, "nope", "x.jpg", b"x").await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);
    assert!(files_in(&folder).is_empty());

    // Uploaded: the file is in the suggested folder, a safe name, and is the asset's file.
    let csrf = browser.get(&page_uri).await.csrf_token();
    let page = upload(&mut browser, &action, &csrf, "IMG 0001?.jpg", b"first").await;
    assert_eq!(
        page.location.as_deref(),
        Some(format!("/assets/{asset}?notice=uploaded").as_str()),
        "{}",
        page.body
    );
    let stored: Option<String> =
        sqlx::query_scalar!("SELECT file_path FROM assets WHERE pkid = $1", asset)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        stored.as_deref(),
        Some("main/library/music/IMG 0001_.jpg")
    );
    assert_eq!(
        std::fs::read(folder.join("IMG 0001_.jpg")).unwrap(),
        b"first"
    );
    let page = browser.get(&format!("{page_uri}?notice=uploaded")).await;
    assert!(page.body.contains("Uploaded to the NAS."));
    assert!(page.body.contains("<img"), "a photo previews in place");

    // Who did it is in the audit log.
    let logged: i64 = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM audit_events
            WHERE object_type = 'assets' AND object_id = $1 AND actor_user_id = $2
              AND action = 'assets.update'"#,
        asset,
        dana
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(logged, 1);

    // The same name again never replaces the first file; the asset moves to the new one.
    let csrf = browser.get(&page_uri).await.csrf_token();
    let page = upload(&mut browser, &action, &csrf, "IMG 0001?.jpg", b"second").await;
    assert!(page.location.is_some(), "{}", page.body);
    assert_eq!(
        std::fs::read(folder.join("IMG 0001_.jpg")).unwrap(),
        b"first"
    );
    assert_eq!(
        std::fs::read(folder.join("IMG 0001_-2.jpg")).unwrap(),
        b"second"
    );
    assert_eq!(files_in(&folder), ["IMG 0001_-2.jpg", "IMG 0001_.jpg"]);

    // No file picked, or an empty one: said in words, nothing written.
    let csrf = browser.get(&page_uri).await.csrf_token();
    let page = upload(&mut browser, &action, &csrf, "", b"").await;
    assert!(
        page.body.contains("Pick a file to upload."),
        "{}",
        page.body
    );
    let page = upload(&mut browser, &action, &csrf, "empty.txt", b"").await;
    assert!(page.body.contains("That file is empty."), "{}", page.body);
    assert_eq!(files_in(&folder).len(), 2, "no hidden leftovers either");

    std::fs::remove_dir_all(&base).unwrap();
}

#[sqlx::test]
async fn an_asset_whose_calendar_has_no_folder_says_so(pool: PgPool) {
    let base = share();
    set_root(&pool, &base.join("root")).await;
    let (dana, mut browser) = plain_browser(&pool, "dana").await;
    let mut tx = audit_tx(&pool).await;
    let main = add_calendar(&mut tx, "Main").await;
    sqlx::query!(
        "UPDATE calendars SET folder_path = NULL WHERE pkid = $1",
        main
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    grant_on_calendar(&mut tx, dana, main, &["assets"], true).await;
    let asset = add_asset(&mut tx, main, "Still", "music").await;
    tx.commit().await.unwrap();
    let csrf = browser.get(&format!("/assets/{asset}")).await.csrf_token();
    let page = upload(
        &mut browser,
        &format!("/assets/{asset}/upload"),
        &csrf,
        "a.jpg",
        b"x",
    )
    .await;
    assert!(
        page.body.contains("calendar has no folder on the NAS"),
        "{}",
        page.body
    );
    std::fs::remove_dir_all(&base).unwrap();
}

#[sqlx::test]
async fn a_phone_photo_becomes_a_gear_thumbnail(pool: PgPool) {
    let base = share();
    let root = base.join("root");
    set_root(&pool, &root).await;
    let (user, mut browser) = plain_browser(&pool, "gus").await;
    let mut tx = audit_tx(&pool).await;
    grant_company_wide(&mut tx, user, &["equipment"]).await;
    let model = add_model(&mut tx, "Sony FX3", "gear").await;
    tx.commit().await.unwrap();
    let page_uri = format!("/equipment-models/{model}");
    let action = format!("/equipment-models/{model}/upload");

    let page = browser.get(&page_uri).await;
    assert!(page.body.contains(&action), "{}", page.body);
    let csrf = page.csrf_token();

    // Only pictures a browser can show.
    let page = upload(&mut browser, &action, &csrf, "IMG_0001.HEIC", b"heic").await;
    assert!(
        page.body.contains("must be a PNG, JPEG, GIF, WebP or AVIF"),
        "{}",
        page.body
    );
    assert!(files_in(&root.join("_company/gear")).is_empty());

    let page = upload(&mut browser, &action, &csrf, "fx3.JPG", b"jpeg").await;
    assert!(page.location.is_some(), "{}", page.body);
    let stored: Option<String> = sqlx::query_scalar!(
        "SELECT thumbnail_path FROM equipment_models WHERE pkid = $1",
        model
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stored.as_deref(), Some("_company/gear/fx3.JPG"));
    let page = browser.get(&format!("{page_uri}/thumbnail")).await;
    assert_eq!(page.bytes, b"jpeg");

    std::fs::remove_dir_all(&base).unwrap();
}
