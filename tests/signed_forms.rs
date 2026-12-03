//! Signed forms on the NAS: a talent release or a clearance is filed with its signed copy
//! uploaded from a phone (a PDF or a photo), kept in the person's or the location's own
//! paperwork folder, and listed on that person's or location's page.

mod common;

use axum::http::StatusCode;
use common::*;
use sqlx::PgPool;
use uuid::Uuid;

struct World {
    base: std::path::PathBuf,
    root: std::path::PathBuf,
    video: Uuid,
    booking: Uuid,
    talent: Uuid,
}

async fn world(pool: &PgPool, user: Uuid, screens: &[&str]) -> World {
    let base = std::env::temp_dir().join(format!("mcm-signed-{}", Uuid::new_v4()));
    let root = base.join("root");
    std::fs::create_dir_all(&root).unwrap();
    let mut tx = audit_tx(pool).await;
    sqlx::query!(
        "UPDATE app_settings SET file_root = $1",
        root.to_str().unwrap()
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let main = add_calendar(&mut tx, "Main").await;
    sqlx::query!(
        "UPDATE calendars SET folder_path = 'main' WHERE pkid = $1",
        main
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let youtube = add_channel(&mut tx, main, "YouTube", "0", None)
        .await
        .unwrap();
    let series = add_series(&mut tx, youtube, "Weekly", "UTC").await.unwrap();
    let video = add_video(&mut tx, series, "Advent hope", "2099-06-10 10:00").await;
    let shoot = add_appointment(
        &mut tx,
        video,
        "Studio A",
        "2099-06-01 14:00Z",
        "2099-06-01 16:00Z",
    )
    .await
    .unwrap();
    let talent = add_talent(&mut tx, "Jane Doe").await;
    let booking = book_talent(&mut tx, shoot, talent).await;
    grant_on_calendar(&mut tx, user, main, screens, true).await;
    grant_company_wide(&mut tx, user, &["talent", "locations"]).await;
    tx.commit().await.unwrap();
    World {
        base,
        root,
        video,
        booking,
        talent,
    }
}

/// Files a release from the booking page's form.
async fn file(browser: &mut Browser, action: &str, csrf: &str, covers: &str, name: &str) -> Page {
    post_with_file(
        browser,
        action,
        &[
            ("csrf_token", csrf),
            ("covers", covers),
            ("signed_at", "2099-06-01T15:00"),
            ("expires_at", ""),
        ],
        name,
        b"signed",
    )
    .await
}

#[sqlx::test]
async fn a_photo_of_a_signed_release_is_kept_with_the_person(pool: PgPool) {
    let (user, mut browser) = plain_browser(&pool, "gus").await;
    let w = world(&pool, user, &["appointments", "releases"]).await;
    let booking_page = format!("/talent-bookings/{}", w.booking);
    let action = format!("{booking_page}/release");

    let page = browser.get(&booking_page).await;
    assert!(page.body.contains(&action), "{}", page.body);
    let csrf = page.csrf_token();
    // Only a PDF or a picture; and what it covers is needed. Nothing is kept either way.
    let page = file(
        &mut browser,
        &action,
        &csrf,
        "All media, worldwide",
        "release.docx",
    )
    .await;
    assert!(
        page.body.contains("must be a PDF or a photo"),
        "{}",
        page.body
    );
    let page = file(&mut browser, &action, &csrf, "  ", "IMG_0001.JPG").await;
    assert!(page.body.contains("Nothing was filed"), "{}", page.body);
    let folder = w.root.join("_company/paperwork/talent/jane-doe");
    assert!(!folder.exists());
    let staged: Vec<_> = std::fs::read_dir(w.root.join(".uploads"))
        .map(|d| d.flatten().collect())
        .unwrap_or_default();
    assert!(staged.is_empty(), "no staged leftovers");

    // Filed: the photo is in Jane's folder, named for the shoot, and the release is in hand.
    let page = file(
        &mut browser,
        &action,
        &csrf,
        "All media, worldwide",
        "IMG_0001.JPG",
    )
    .await;
    let location = page.location.clone().expect("filed");
    assert!(location.ends_with("?notice=uploaded"), "{location}");
    let release = Uuid::parse_str(
        location
            .trim_start_matches("/talent-releases/")
            .split('?')
            .next()
            .unwrap(),
    )
    .unwrap();
    let stored = sqlx::query!(
        "SELECT x.file_path, x.file_url, t.folder_path
           FROM talent_releases x
           JOIN appointment_talent b ON b.pkid = x.booking_id
           JOIN talent t ON t.pkid = b.talent_id
          WHERE x.pkid = $1",
        release
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        stored.file_path.as_deref(),
        Some("_company/paperwork/talent/jane-doe/2099-06-01_studio-a_release.jpg")
    );
    assert_eq!(stored.file_url, None);
    assert_eq!(
        stored.folder_path.as_deref(),
        Some("_company/paperwork/talent/jane-doe"),
        "the person's folder is kept"
    );
    assert_eq!(
        std::fs::read(folder.join("2099-06-01_studio-a_release.jpg")).unwrap(),
        b"signed"
    );
    let status: String = sqlx::query_scalar!(
        r#"SELECT status AS "status!" FROM video_releases WHERE need_id = $1"#,
        w.booking
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(status, "ok");

    // The release page shows the photo; it opens for people who may see releases.
    let page = browser.get(&location).await;
    assert!(page.body.contains("<img"), "{}", page.body);
    let file = browser
        .get(&format!("/talent-releases/{release}/file"))
        .await;
    assert_eq!(file.bytes, b"signed");

    // Jane's page lists what she signed, and her folder.
    let page = browser.get(&format!("/talent/{}", w.talent)).await;
    assert!(page.body.contains("_company/paperwork/talent/jane-doe"));
    assert!(page
        .body
        .contains(&format!("/talent-releases/{release}/file")));
    assert!(page.body.contains("Studio A"));

    // A better scan later: a new file beside the first, which stays.
    let csrf = browser.get(&location).await.csrf_token();
    let page = post_with_file(
        &mut browser,
        &format!("/talent-releases/{release}/upload"),
        &[("csrf_token", &csrf)],
        "scan.pdf",
        b"%PDF",
    )
    .await;
    assert!(page.location.is_some(), "{}", page.body);
    assert!(folder.join("2099-06-01_studio-a_release.jpg").exists());
    assert_eq!(
        std::fs::read(folder.join("2099-06-01_studio-a_release.pdf")).unwrap(),
        b"%PDF"
    );

    std::fs::remove_dir_all(&w.base).unwrap();
}

#[sqlx::test]
async fn only_people_who_may_file_releases_upload_them(pool: PgPool) {
    let (user, mut browser) = plain_browser(&pool, "vic").await;
    let w = world(&pool, user, &["appointments"]).await;
    let page = browser
        .get(&format!("/talent-bookings/{}", w.booking))
        .await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(!page.body.contains("/release\""));
    let csrf = page.csrf_token();
    let page = post_with_file(
        &mut browser,
        &format!("/talent-bookings/{}/release", w.booking),
        &[("csrf_token", &csrf), ("covers", "x")],
        "a.jpg",
        b"x",
    )
    .await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);
    assert!(!w.root.join("_company").exists());
    std::fs::remove_dir_all(&w.base).unwrap();
}

#[sqlx::test]
async fn a_location_release_is_kept_with_the_location(pool: PgPool) {
    let (user, mut browser) = plain_browser(&pool, "lou").await;
    let w = world(&pool, user, &["videos", "releases"]).await;

    // A new location gets its folder named.
    let csrf = browser.get("/locations/new").await.csrf_token();
    let page = browser
        .post(
            "/locations",
            &[("csrf_token", &csrf), ("name", "Cafe on King St")],
        )
        .await;
    let cafe = Uuid::parse_str(
        page.location
            .expect("added")
            .trim_start_matches("/locations/")
            .split('?')
            .next()
            .unwrap(),
    )
    .unwrap();
    let folder: Option<String> =
        sqlx::query_scalar!("SELECT folder_path FROM locations WHERE pkid = $1", cafe)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        folder.as_deref(),
        Some("_company/paperwork/locations/cafe-on-king-st")
    );

    let mut tx = audit_tx(&pool).await;
    let need: Uuid = sqlx::query_scalar!(
        "INSERT INTO clearance_needs (calendar_id, video_id, kind_id, name, location_id,
                                      needs_location)
         SELECT v.calendar_id, v.pkid, k.pkid, 'The cafe', $2, TRUE
           FROM videos v, clearance_kinds k WHERE v.pkid = $1 AND k.code = 'location'
         RETURNING pkid",
        w.video,
        cafe
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let book = add_clearance_need(&mut tx, w.video, "Chapter 1", "content").await;
    tx.commit().await.unwrap();

    let page = browser.get(&format!("/clearance-needs/{need}")).await;
    assert!(
        page.body.contains(&format!("/locations/{cafe}")),
        "{}",
        page.body
    );
    let csrf = page.csrf_token();
    let page = post_with_file(
        &mut browser,
        &format!("/clearance-needs/{need}/clearance"),
        &[
            ("csrf_token", &csrf),
            ("holder", "Pat, the owner"),
            ("covers", "Filming inside, 2099"),
            ("signed_at", "2099-05-01T10:00"),
            ("expires_at", ""),
        ],
        "IMG_0002.heic",
        b"heic",
    )
    .await;
    let location = page.location.expect("filed");
    let clearance = Uuid::parse_str(
        location
            .trim_start_matches("/clearances/")
            .split('?')
            .next()
            .unwrap(),
    )
    .unwrap();
    let path: Option<String> = sqlx::query_scalar!(
        "SELECT file_path FROM clearances WHERE pkid = $1",
        clearance
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        path.as_deref(),
        Some("_company/paperwork/locations/cafe-on-king-st/advent-hope_the-cafe_release.heic")
    );
    // A HEIC photo can't be shown in a browser, so the page says to open it from the NAS.
    let page = browser.get(&location).await;
    assert!(page.body.contains("open it from the NAS"), "{}", page.body);

    // The location's page lists it.
    let page = browser.get(&format!("/locations/{cafe}")).await;
    assert!(page.body.contains("Pat, the owner"), "{}", page.body);
    assert!(page.body.contains(&format!("/clearances/{clearance}/file")));

    // A content clearance goes in the calendar's paperwork.
    let csrf = browser
        .get(&format!("/clearance-needs/{book}"))
        .await
        .csrf_token();
    let page = post_with_file(
        &mut browser,
        &format!("/clearance-needs/{book}/clearance"),
        &[
            ("csrf_token", &csrf),
            ("holder", "The publisher"),
            ("covers", "Reading chapter 1"),
            ("signed_at", "2099-05-01T10:00"),
        ],
        "permission.pdf",
        b"%PDF",
    )
    .await;
    assert!(page.location.is_some(), "{}", page.body);
    assert!(w
        .root
        .join("main/paperwork/clearances/advent-hope_chapter-1.pdf")
        .exists());

    std::fs::remove_dir_all(&w.base).unwrap();
}
