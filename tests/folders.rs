//! Folders on the NAS (docs/nas-layout.md): calendars, series, videos and appointments are given
//! a folder named from their names when they are made, keep it when renamed or moved, and can
//! have it changed by hand; an asset file typed as a bare name goes in its suggested folder.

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

fn added(page: &Page) -> Uuid {
    let location = page.location.as_deref().expect("added");
    let id = location
        .rsplit('/')
        .next()
        .unwrap()
        .split('?')
        .next()
        .unwrap();
    Uuid::parse_str(id).unwrap()
}

async fn folder_of(pool: &PgPool, table: &str, id: Uuid) -> Option<String> {
    sqlx::query_scalar::<_, Option<String>>(sqlx::AssertSqlSafe(format!(
        "SELECT folder_path FROM {table} WHERE pkid = $1"
    )))
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn code_id(pool: &PgPool, table: &str, code: &str) -> String {
    sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(format!(
        "SELECT pkid::text FROM {table} WHERE code = $1"
    )))
    .bind(code)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test]
async fn names_become_folder_names(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let names = sqlx::query!(
        r#"SELECT folder_slug('Client: Acme') AS "a!", folder_slug('Épisode spécial — Noël!') AS "b!",
                  folder_slug('???') AS "c!", folder_slug(repeat('ab ', 30)) AS "d!""#
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    let names = (names.a, names.b, names.c, names.d);
    assert_eq!(names.0, "client-acme");
    assert_eq!(names.1, "episode-special-noel");
    assert_eq!(names.2, "untitled");
    assert_eq!(names.3.len(), 40, "{}", names.3);
    assert!(!names.3.ends_with('-'));
}

#[sqlx::test]
async fn new_rows_get_a_folder_that_never_moves_by_itself(pool: PgPool) {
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
    let numbered = add_video(&mut tx, series, "Advent: Hope", "2026-12-06 10:00").await;
    sqlx::query!(
        "UPDATE videos SET episode_number = 12 WHERE pkid = $1",
        numbered
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    folders::suggest(&mut tx, Owner::Video, numbered)
        .await
        .unwrap();
    let special = add_video(&mut tx, series, "Christmas Eve", "2026-12-24 19:00").await;
    folders::suggest(&mut tx, Owner::Video, special)
        .await
        .unwrap();
    // 03:00 UTC on 4 December is still the 3rd on the series' clock (Toronto).
    let shoot = add_appointment(
        &mut tx,
        numbered,
        "Sermon, studio A",
        "2026-12-04 03:00Z",
        "2026-12-04 04:00Z",
    )
    .await
    .unwrap();
    folders::suggest(&mut tx, Owner::Appointment, shoot)
        .await
        .unwrap();
    // A second series of the same name on an archived row keeps its folder; a new one gets -2.
    sqlx::query!(
        "UPDATE series SET archived_at = now() WHERE pkid = $1",
        series
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let again = add_series(&mut tx, channel, "Sunday service", "America/Toronto")
        .await
        .unwrap();
    folders::suggest(&mut tx, Owner::Series, again)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    assert_eq!(
        folder_of(&pool, "calendars", calendar).await.as_deref(),
        Some("main-brand")
    );
    assert_eq!(
        folder_of(&pool, "series", series).await.as_deref(),
        Some("main-brand/sunday-service")
    );
    assert_eq!(
        folder_of(&pool, "videos", numbered).await.as_deref(),
        Some("main-brand/sunday-service/E012/advent-hope")
    );
    assert_eq!(
        folder_of(&pool, "videos", special).await.as_deref(),
        Some("main-brand/sunday-service/2026-12-24/christmas-eve")
    );
    assert_eq!(
        folder_of(&pool, "appointments", shoot).await.as_deref(),
        Some("main-brand/sunday-service/E012/advent-hope/shoots/2026-12-03_sermon-studio-a")
    );
    assert_eq!(
        folder_of(&pool, "series", again).await.as_deref(),
        Some("main-brand/sunday-service-2")
    );

    // Renaming and moving the video leaves its folder alone.
    let mut tx = audit_tx(&pool).await;
    sqlx::query!(
        "UPDATE videos SET working_title = 'Advent week one', release_local = '2026-12-13 10:00'
          WHERE pkid = $1",
        numbered
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    folders::suggest(&mut tx, Owner::Video, numbered)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        folder_of(&pool, "videos", numbered).await.as_deref(),
        Some("main-brand/sunday-service/E012/advent-hope")
    );

    // Two rows can't share a folder, and a folder can't leave the root.
    let mut tx = audit_tx(&pool).await;
    let shared = sqlx::query!(
        "UPDATE videos SET folder_path = 'main-brand/sunday-service/E012/advent-hope' WHERE pkid = $1",
        special
    )
    .execute(&mut *tx)
    .await;
    assert!(refusal(shared).contains("videos_folder_path_unique"));
    drop(tx);
    let mut tx = audit_tx(&pool).await;
    let outside = sqlx::query!(
        "UPDATE videos SET folder_path = '../elsewhere' WHERE pkid = $1",
        special
    )
    .execute(&mut *tx)
    .await;
    assert!(refusal(outside).contains("videos_folder_path_ok"));
}

#[sqlx::test]
async fn the_screens_name_folders_and_take_a_typed_one(pool: PgPool) {
    let (_, mut admin) = admin_browser(&pool, "ann").await;
    let page = submit(
        &mut admin,
        "/admin/calendars/new",
        "/admin/calendars",
        &[("name", "Main brand"), ("description", "")],
    )
    .await;
    let calendar = added(&page);
    assert_eq!(
        folder_of(&pool, "calendars", calendar).await.as_deref(),
        Some("main-brand")
    );

    // A typed folder wins, made relative to the file root; empty keeps the saved one.
    let page = submit(
        &mut admin,
        "/admin/calendars/new",
        "/admin/calendars",
        &[
            ("name", "Client: Acme"),
            ("description", ""),
            ("folder_path", "clients/acme/"),
        ],
    )
    .await;
    let acme = added(&page);
    assert_eq!(
        folder_of(&pool, "calendars", acme).await.as_deref(),
        Some("clients/acme")
    );
    let page = submit(
        &mut admin,
        &format!("/admin/calendars/{acme}"),
        &format!("/admin/calendars/{acme}"),
        &[
            ("name", "Acme Corp"),
            ("description", ""),
            ("folder_path", ""),
        ],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    assert_eq!(
        folder_of(&pool, "calendars", acme).await.as_deref(),
        Some("clients/acme")
    );

    // A folder that could leave the root is refused in words.
    let page = submit(
        &mut admin,
        &format!("/admin/calendars/{acme}"),
        &format!("/admin/calendars/{acme}"),
        &[
            ("name", "Acme Corp"),
            ("description", ""),
            ("folder_path", "../acme"),
        ],
    )
    .await;
    assert!(
        page.body.contains("Give a folder inside the file root"),
        "{}",
        page.body
    );

    // Videos added on the screen get theirs, and the page shows it.
    let mut tx = audit_tx(&pool).await;
    let channel = add_channel(&mut tx, calendar, "YouTube main", "0", None)
        .await
        .unwrap();
    let series = add_series(&mut tx, channel, "Sunday Service", "America/Toronto")
        .await
        .unwrap();
    folders::suggest(&mut tx, Owner::Series, series)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let format = code_id(&pool, "video_formats", "long_form").await;
    let series_text = series.to_string();
    let page = submit(
        &mut admin,
        "/videos/new",
        "/videos",
        &[
            ("series_id", &series_text),
            ("episode_number", "7"),
            ("working_title", "Hope"),
            ("release_local", "2026-12-06T10:00"),
            ("format_id", &format),
            ("brief", ""),
            ("script", ""),
        ],
    )
    .await;
    let video = added(&page);
    assert_eq!(
        folder_of(&pool, "videos", video).await.as_deref(),
        Some("main-brand/sunday-service/E007/hope")
    );
    let page = admin.get(&format!("/videos/{video}")).await;
    assert!(
        page.body.contains("main-brand/sunday-service/E007/hope"),
        "{}",
        page.body
    );
}

#[sqlx::test]
async fn a_bare_asset_file_name_goes_in_its_suggested_folder(pool: PgPool) {
    let (_, mut admin) = admin_browser(&pool, "ann").await;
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
    let video = add_video(&mut tx, series, "Hope", "2026-12-06 10:00").await;
    sqlx::query!(
        "UPDATE videos SET episode_number = 12 WHERE pkid = $1",
        video
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    folders::suggest(&mut tx, Owner::Video, video)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let music = code_id(&pool, "asset_kinds", "music").await;
    let calendar_text = calendar.to_string();

    // In the library, by kind, while no video uses it.
    let page = submit(
        &mut admin,
        "/assets/new",
        "/assets",
        &[
            ("calendar_id", &calendar_text),
            ("kind_id", &music),
            ("name", "Theme"),
            ("file_path", "theme.wav"),
        ],
    )
    .await;
    let theme = added(&page);
    let stored: Option<String> =
        sqlx::query_scalar!("SELECT file_path FROM assets WHERE pkid = $1", theme)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        stored.as_deref(),
        Some("main-brand/library/music/theme.wav")
    );

    // In the episode once exactly one video uses it; a path with a folder is kept as typed.
    let page = submit(
        &mut admin,
        "/assets/new",
        "/assets",
        &[
            ("calendar_id", &calendar_text),
            ("kind_id", &music),
            ("name", "Hope bed"),
        ],
    )
    .await;
    let bed = added(&page);
    let mut tx = audit_tx(&pool).await;
    sqlx::query!(
        "INSERT INTO video_assets (calendar_id, video_id, asset_id) VALUES ($1, $2, $3)",
        calendar,
        video,
        bed
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let page = admin.get(&format!("/assets/{bed}")).await;
    assert!(
        page.body
            .contains("main-brand/sunday-service/E012/hope/media/audio"),
        "{}",
        page.body
    );
    let page = submit(
        &mut admin,
        &format!("/assets/{bed}"),
        &format!("/assets/{bed}"),
        &[
            ("calendar_id", &calendar_text),
            ("kind_id", &music),
            ("name", "Hope bed"),
            ("file_path", "bed.wav"),
            ("notes", ""),
        ],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let stored: Option<String> =
        sqlx::query_scalar!("SELECT file_path FROM assets WHERE pkid = $1", bed)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        stored.as_deref(),
        Some("main-brand/sunday-service/E012/hope/media/audio/bed.wav")
    );
    let page = submit(
        &mut admin,
        &format!("/assets/{bed}"),
        &format!("/assets/{bed}"),
        &[
            ("calendar_id", &calendar_text),
            ("kind_id", &music),
            ("name", "Hope bed"),
            ("file_path", "elsewhere/bed.wav"),
            ("notes", ""),
        ],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let stored: Option<String> =
        sqlx::query_scalar!("SELECT file_path FROM assets WHERE pkid = $1", bed)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(stored.as_deref(), Some("elsewhere/bed.wav"));
}

/// A video's folder is made only when something first goes in it, and then whole: every
/// usual subfolder and its media-calendar.toml. Folders that belong to no video get nothing.
#[sqlx::test]
async fn a_video_folder_is_made_whole_when_first_needed(pool: PgPool) {
    let root = std::env::temp_dir().join(format!("mcm-prepare-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let root_text = root.to_str().unwrap().to_string();
    let mut tx = audit_tx(&pool).await;
    let calendar = add_calendar(&mut tx, "Main").await;
    let channel = add_channel(&mut tx, calendar, "YouTube", "0", None)
        .await
        .unwrap();
    let series = add_series(&mut tx, channel, "Sunday", "America/Toronto")
        .await
        .unwrap();
    let video = add_video(&mut tx, series, "Advent Hope", "2026-12-06 10:00").await;
    sqlx::query!(
        "UPDATE calendars SET folder_path = 'main' WHERE pkid = $1",
        calendar
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query!(
        "UPDATE series SET folder_path = 'main/sunday' WHERE pkid = $1",
        series
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query!(
        "UPDATE videos SET folder_path = 'main/sunday/E001/advent-hope' WHERE pkid = $1",
        video
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let video_dir = root.join("main/sunday/E001/advent-hope");
    assert!(
        !video_dir.exists(),
        "saving a folder makes nothing on the NAS"
    );

    let mut conn = pool.acquire().await.unwrap();
    let found = folders::prepare(&mut conn, &root_text, "main/library/music")
        .await
        .unwrap();
    assert_eq!(found, None);
    assert!(!root.join("main/sunday").exists());

    let found = folders::prepare(
        &mut conn,
        &root_text,
        "main/sunday/E001/advent-hope/shoots/2026-12-01_studio/stills",
    )
    .await
    .unwrap();
    assert_eq!(found, Some(video));
    for sub in folders::EPISODE_FOLDERS {
        assert!(video_dir.join(sub).is_dir(), "{sub}");
    }
    let note = std::fs::read_to_string(video_dir.join("media-calendar.toml")).unwrap();
    assert!(note.contains("title = \"Advent Hope\""), "{note}");
    std::fs::remove_dir_all(&root).unwrap();
}
