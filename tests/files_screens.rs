//! Files on the shared storage: an admin sets the file root, assets keep a path inside it that
//! opens through the app (only for people who can see the asset), each person can say where
//! the share is on their own computer for the path to copy, and equipment models show a
//! thumbnail from the same root.

mod common;

use axum::http::StatusCode;
use common::*;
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

/// A fresh folder standing in for the share, with one file in it and one file beside it.
fn share() -> std::path::PathBuf {
    let base = std::env::temp_dir().join(format!("mcm-share-{}", Uuid::new_v4()));
    std::fs::create_dir_all(base.join("root/Music")).unwrap();
    std::fs::create_dir_all(base.join("root/Gear")).unwrap();
    std::fs::write(base.join("root/Music/intro.wav"), b"RIFF-intro").unwrap();
    std::fs::write(base.join("root/Gear/fx3.png"), b"\x89PNG-fx3").unwrap();
    std::fs::write(base.join("root/page.html"), b"<script>alert(1)</script>").unwrap();
    std::fs::write(base.join("secret.txt"), b"secret").unwrap();
    base
}

async fn set_root(browser: &mut Browser, root: &str) -> Page {
    submit(
        browser,
        "/admin/settings",
        "/admin/settings",
        &[("file_root", root)],
    )
    .await
}

#[sqlx::test]
async fn only_admins_set_the_file_root_and_it_is_checked_and_audited(pool: PgPool) {
    let base = share();
    let root = base.join("root");
    let (_, mut admin) = admin_browser(&pool, "ann").await;

    let page = set_root(&mut admin, "srv/media").await;
    assert!(
        page.body.contains("Give a full folder path"),
        "{}",
        page.body
    );
    let page = set_root(&mut admin, "/srv/../etc").await;
    assert!(
        page.body.contains("Give a full folder path"),
        "{}",
        page.body
    );

    // A trailing slash is tidied away.
    let typed = format!("{}/", root.display());
    let page = set_root(&mut admin, &typed).await;
    assert_eq!(page.location.as_deref(), Some("/admin/settings?saved=1"));
    let saved: Option<String> = sqlx::query_scalar!("SELECT file_root FROM app_settings")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(saved.as_deref(), root.to_str());
    let page = admin.get("/admin/settings?saved=1").await;
    assert!(page.body.contains("Saved."));
    assert!(!page.body.contains("can't find that folder"));
    let logged: i64 = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM audit_events WHERE action = 'app_settings.update'"#
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(logged, 1);

    // A folder the server can't see is saved, with a warning.
    set_root(&mut admin, "/no/such/folder").await;
    let page = admin.get("/admin/settings").await;
    assert!(page.body.contains("can't find that folder"));

    // Not an admin: refused, both ways.
    let (_, mut plain) = plain_browser(&pool, "bob").await;
    assert_eq!(
        plain.get("/admin/settings").await.status,
        StatusCode::FORBIDDEN
    );
    let csrf = plain.get("/dashboard").await.csrf_token();
    let page = plain
        .post(
            "/admin/settings",
            &[("csrf_token", &csrf), ("file_root", "/tmp")],
        )
        .await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);

    std::fs::remove_dir_all(&base).unwrap();
}

#[sqlx::test]
async fn an_asset_file_opens_through_the_app_for_people_who_can_see_it(pool: PgPool) {
    let base = share();
    let root = base.join("root");
    let root_text = root.to_str().unwrap().to_string();
    let (_, mut admin) = admin_browser(&pool, "ann").await;
    set_root(&mut admin, &root_text).await;

    let (user, mut browser) = plain_browser(&pool, "dana").await;
    let mut tx = audit_tx(&pool).await;
    let main = add_calendar(&mut tx, "Main").await;
    let other = add_calendar(&mut tx, "Other").await;
    grant_on_calendar(&mut tx, user, main, &["assets"], true).await;
    let theirs = add_asset(&mut tx, other, "Their music", "music").await;
    sqlx::query!(
        "UPDATE assets SET file_path = 'Music/intro.wav' WHERE pkid = $1",
        theirs
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let music: String = sqlx::query_scalar!(
        r#"SELECT pkid::text AS "pkid!" FROM asset_kinds WHERE code = 'music'"#
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let main_text = main.to_string();

    // A path that could leave the root is refused in words.
    let page = submit(
        &mut browser,
        "/assets/new",
        "/assets",
        &[
            ("calendar_id", &main_text),
            ("kind_id", &music),
            ("name", "Intro music"),
            ("file_path", "../secret.txt"),
        ],
    )
    .await;
    assert!(
        page.body.contains("Give a path inside the file root"),
        "{}",
        page.body
    );

    // A full path inside the root is kept relative.
    let full = format!("{root_text}/Music/intro.wav");
    let page = submit(
        &mut browser,
        "/assets/new",
        "/assets",
        &[
            ("calendar_id", &main_text),
            ("kind_id", &music),
            ("name", "Intro music"),
            ("file_path", &full),
        ],
    )
    .await;
    let location = page.location.expect("added");
    let asset = Uuid::parse_str(
        location
            .rsplit('/')
            .next()
            .unwrap()
            .split('?')
            .next()
            .unwrap(),
    )
    .unwrap();
    let stored: Option<String> =
        sqlx::query_scalar!("SELECT file_path FROM assets WHERE pkid = $1", asset)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(stored.as_deref(), Some("Music/intro.wav"));

    // The page offers Open and the server's full path to copy.
    let page = browser.get(&format!("/assets/{asset}")).await;
    assert!(page.body.contains(&format!("/assets/{asset}/file")));
    assert!(page.body.contains(&full), "{}", page.body);

    // Open sends the file; audio shows in the browser.
    let page = browser.get(&format!("/assets/{asset}/file")).await;
    assert_eq!(page.status, StatusCode::OK);
    assert_eq!(page.bytes, b"RIFF-intro");
    assert!(page.content_type.unwrap().starts_with("audio/"));

    // With their own folder set, the path to copy starts there.
    let page = submit(
        &mut browser,
        "/account/file-folder",
        "/account/file-folder",
        &[("folder", "Z:\\Media")],
    )
    .await;
    assert_eq!(
        page.location.as_deref(),
        Some("/account/file-folder?saved=1")
    );
    let page = browser.get(&format!("/assets/{asset}")).await;
    assert!(
        page.body.contains("Z:\\Media\\Music\\intro.wav"),
        "{}",
        page.body
    );

    // Another calendar's asset file isn't theirs to open.
    let page = browser.get(&format!("/assets/{theirs}/file")).await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);

    // A missing file, or one leaving the root by a link, says so.
    std::os::unix::fs::symlink(base.join("secret.txt"), root.join("Music/leak.wav")).unwrap();
    let mut tx = audit_tx(&pool).await;
    sqlx::query!(
        "UPDATE assets SET file_path = 'Music/leak.wav' WHERE pkid = $1",
        asset
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let page = browser.get(&format!("/assets/{asset}/file")).await;
    assert_eq!(page.status, StatusCode::NOT_FOUND);
    assert!(!page.body.contains("secret"));

    // A web page on the share downloads instead of running as part of the site.
    let mut tx = audit_tx(&pool).await;
    sqlx::query!(
        "UPDATE assets SET file_path = 'page.html' WHERE pkid = $1",
        asset
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let page = browser.get(&format!("/assets/{asset}/file")).await;
    assert_eq!(page.status, StatusCode::OK);
    assert_eq!(
        page.content_type.as_deref(),
        Some("application/octet-stream")
    );

    std::fs::remove_dir_all(&base).unwrap();
}

#[sqlx::test]
async fn equipment_models_show_a_thumbnail_from_the_file_root(pool: PgPool) {
    let base = share();
    let root_text = base.join("root").to_str().unwrap().to_string();
    let (_, mut admin) = admin_browser(&pool, "ann").await;
    set_root(&mut admin, &root_text).await;

    let (user, mut browser) = plain_browser(&pool, "gwen").await;
    let mut tx = audit_tx(&pool).await;
    grant_company_wide(&mut tx, user, &["equipment"]).await;
    let camera = add_model(&mut tx, "Sony FX3", "gear").await;
    let item = add_item(&mut tx, camera).await.unwrap();
    tx.commit().await.unwrap();
    let gear: String = sqlx::query_scalar!(
        r#"SELECT pkid::text AS "pkid!" FROM equipment_kinds WHERE code = 'gear'"#
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let uri = format!("/equipment-models/{camera}");

    // Only pictures.
    let page = submit(
        &mut browser,
        &uri,
        &uri,
        &[
            ("name", "Sony FX3"),
            ("kind_id", &gear),
            ("thumbnail_path", "Music/intro.wav"),
        ],
    )
    .await;
    assert!(page.body.contains("ending in .png"), "{}", page.body);

    let page = submit(
        &mut browser,
        &uri,
        &uri,
        &[
            ("name", "Sony FX3"),
            ("kind_id", &gear),
            ("thumbnail_path", "Gear\\fx3.png"),
        ],
    )
    .await;
    assert!(page.status.is_redirection(), "{}", page.body);
    let page = browser.get(&uri).await;
    assert!(page.body.contains(&format!("{uri}/thumbnail")));
    let page = browser.get(&format!("/equipment/{item}")).await;
    assert!(
        page.body.contains(&format!("{uri}/thumbnail")),
        "{}",
        page.body
    );

    let page = browser.get(&format!("{uri}/thumbnail")).await;
    assert_eq!(page.status, StatusCode::OK);
    assert_eq!(page.content_type.as_deref(), Some("image/png"));
    assert_eq!(page.bytes, b"\x89PNG-fx3");

    // No Equipment screen, no picture.
    let (_, mut plain) = plain_browser(&pool, "hal").await;
    assert_eq!(
        plain.get(&format!("{uri}/thumbnail")).await.status,
        StatusCode::FORBIDDEN
    );

    std::fs::remove_dir_all(&base).unwrap();
}
