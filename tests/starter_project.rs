//! "Make starter project" on a video writes a Kdenlive project into the video's folder on the
//! share, with the episode's folders, never overwrites one, saves its path, and needs Videos
//! modify.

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

/// A fresh folder standing in for the share, with a music file in the calendar's library.
fn share() -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!("mcm-starter-{}", Uuid::new_v4()));
    std::fs::create_dir_all(root.join("main-brand/library/music")).unwrap();
    std::fs::write(
        root.join("main-brand/library/music/theme.wav"),
        b"not really a wav",
    )
    .unwrap();
    root
}

async fn add_segment(
    conn: &mut sqlx::PgConnection,
    video: Uuid,
    position: i32,
    title: &str,
    planned: Option<i32>,
) -> Uuid {
    sqlx::query_scalar!(
        "INSERT INTO segments (calendar_id, video_id, position, kind_id, title, planned_seconds,
                               workflow_id, state_id)
         SELECT v.calendar_id, v.pkid, $2, (SELECT pkid FROM segment_kinds WHERE code = 'main'),
                $3, $4, w.pkid, u.state_id
           FROM videos v, workflows w
           JOIN workflow_state_usage u ON u.workflow_id = w.pkid AND u.is_initial
          WHERE v.pkid = $1 AND w.kind = 'segment' AND w.is_default
         RETURNING pkid",
        video,
        position,
        title,
        planned
    )
    .fetch_one(conn)
    .await
    .unwrap()
}

#[sqlx::test]
async fn a_starter_project_is_written_into_the_video_folder(pool: PgPool) {
    let root = share();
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
    let no_folder = add_video(&mut tx, series, "Unfiled", "2026-12-13 10:00").await;
    add_segment(&mut tx, no_folder, 1, "Intro", Some(30)).await;
    let intro = add_segment(&mut tx, video, 1, "Intro", Some(30)).await;
    add_segment(&mut tx, video, 2, "Sermon", None).await;
    let theme = add_asset(&mut tx, calendar, "Theme", "music").await;
    sqlx::query!(
        "UPDATE assets SET file_path = 'main-brand/library/music/theme.wav' WHERE pkid = $1",
        theme
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO segment_assets (calendar_id, segment_id, asset_id, position) VALUES ($1, $2, $3, 1)",
        calendar,
        intro,
        theme
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // Someone who can only see videos can't make one.
    let (viewer, mut browser) = plain_browser(&pool, "vic").await;
    let mut tx = audit_tx(&pool).await;
    grant_on_calendar(&mut tx, viewer, calendar, &["videos"], false).await;
    tx.commit().await.unwrap();
    let csrf = browser.get(&format!("/videos/{video}")).await.csrf_token();
    let page = browser
        .post(
            &format!("/videos/{video}/starter-project"),
            &[("csrf_token", &csrf)],
        )
        .await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);

    let page = submit(
        &mut admin,
        &format!("/videos/{video}"),
        &format!("/videos/{video}/starter-project"),
        &[],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    assert!(page.location.unwrap().contains("notice=starter_made"));

    let episode = root.join("main-brand/sunday-service/E012_hope");
    for sub in [
        "shoots",
        "project/cache",
        "media/photos",
        "exports/master",
        "thumbnails",
    ] {
        assert!(episode.join(sub).is_dir(), "{sub}");
    }
    // The project sits in the episode folder and names every file from there, with no root,
    // so the folder can move and the project still opens.
    let first = episode.join("sunday-service_E012_hope.kdenlive");
    let xml = std::fs::read_to_string(&first).unwrap();
    assert!(xml.contains("Sunday Service 12: Hope"), "{xml}");
    assert!(xml.contains(">../../library/music/theme.wav<"), "{xml}");
    assert!(!xml.contains(&root_text), "{xml}");
    assert!(!xml.contains(" root="), "{xml}");
    assert!(xml.contains("Sermon"));
    // Kdenlive's project folder (cache and proxies) is the episode's project/cache.
    assert!(
        xml.contains("<property name=\"kdenlive:docproperties.storagefolder\">project/cache/"),
        "{xml}"
    );
    // Each folder says what it holds.
    let about = |folder: &str| {
        std::fs::read_to_string(root.join(folder).join("media-calendar.toml")).unwrap()
    };
    let note = about("main-brand/sunday-service/E012_hope");
    for line in [
        "kind = \"video\"",
        "title = \"Hope\"",
        "series = \"Sunday Service\"",
        "episode = 12",
        "project = \"sunday-service_E012_hope.kdenlive\"",
    ] {
        assert!(note.lines().any(|l| l == line), "{line} in {note}");
    }
    assert!(
        note.contains(&format!("page = \"/videos/{video}\"")),
        "{note}"
    );
    assert!(about("main-brand/sunday-service").contains("kind = \"series\""));
    assert!(about("main-brand").contains("kind = \"calendar\""));
    let saved: Option<String> =
        sqlx::query_scalar!("SELECT project_path FROM videos WHERE pkid = $1", video)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        saved.as_deref(),
        Some("main-brand/sunday-service/E012_hope/sunday-service_E012_hope.kdenlive")
    );

    // An editor's changes are never overwritten: the second goes next to it.
    std::fs::write(&first, "edited by hand").unwrap();
    let page = submit(
        &mut admin,
        &format!("/videos/{video}"),
        &format!("/videos/{video}/starter-project"),
        &[],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    assert_eq!(std::fs::read_to_string(&first).unwrap(), "edited by hand");
    assert!(episode
        .join("sunday-service_E012_hope_v02.kdenlive")
        .is_file());
    assert!(about("main-brand/sunday-service/E012_hope")
        .contains("project = \"sunday-service_E012_hope_v02.kdenlive\""));

    // The page shows it to anyone who can see the video, to copy.
    let page = browser.get(&format!("/videos/{video}")).await;
    assert!(
        page.body.contains("sunday-service_E012_hope_v02.kdenlive"),
        "{}",
        page.body
    );
    assert!(!page.body.contains("Make starter project"));

    // A video with no folder is refused in words, and nothing is written.
    let page = submit(
        &mut admin,
        &format!("/videos/{no_folder}"),
        &format!("/videos/{no_folder}/starter-project"),
        &[],
    )
    .await;
    assert!(
        page.body.contains("has no folder on the NAS yet"),
        "{}",
        page.body
    );
    // Shown at the top of the page, above the title, not only down in the details form.
    let alert = page
        .body
        .find("<p role=\"alert\"><strong>This video has no folder")
        .expect("refusal shown as an alert");
    assert!(alert < page.body.find("<h1>").unwrap(), "{}", page.body);

    std::fs::remove_dir_all(&root).unwrap();
}
