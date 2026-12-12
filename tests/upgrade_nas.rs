//! "Upgrade NAS folders": a video folder in the old layout (E012_hope) moves into its slot
//! folder (E012/hope) with every saved path, its old Kdenlive project gets a copy with
//! relative paths beside it, nothing is deleted or written over, and a second run finds
//! nothing to do.

mod common;

use axum::http::StatusCode;
use common::*;
use media_calendar_manager::{audit::RequestMeta, upgrade};
use sqlx::PgPool;
use uuid::Uuid;

#[sqlx::test]
async fn old_folders_and_projects_are_brought_up_to_date(pool: PgPool) {
    let root = std::env::temp_dir().join(format!("mcm-upgrade-{}", Uuid::new_v4()));
    let root_text = root.to_str().unwrap().to_string();
    let old = root.join("main/sun/E012_hope");
    std::fs::create_dir_all(old.join("media")).unwrap();
    std::fs::create_dir_all(old.join("project")).unwrap();
    std::fs::write(old.join("media/a.png"), b"png").unwrap();
    let old_xml = format!(
        r#"<?xml version='1.0' encoding='utf-8'?>
<mlt LC_NUMERIC="C" producer="main_bin" root="{0}/project" version="7.38.0">
 <producer id="producer0"><property name="resource">{0}/media/a.png</property><property name="mlt_service">qimage</property></producer>
 <playlist id="playlist0"><entry producer="producer0" in="0" out="24"/></playlist>
 <playlist id="main_bin">
  <property name="kdenlive:docproperties.storagefolder">{0}/project/cache/1</property>
  <entry producer="producer0"/>
 </playlist>
</mlt>
"#,
        old.display()
    );
    std::fs::write(old.join("project/sun_E012.kdenlive"), &old_xml).unwrap();

    let mut tx = audit_tx(&pool).await;
    sqlx::query!("UPDATE app_settings SET file_root = $1", root_text)
        .execute(&mut *tx)
        .await
        .unwrap();
    let calendar = add_calendar(&mut tx, "Main").await;
    let channel = add_channel(&mut tx, calendar, "YouTube", "0", None)
        .await
        .unwrap();
    let series = add_series(&mut tx, channel, "Sun", "America/Toronto")
        .await
        .unwrap();
    let video = add_video(&mut tx, series, "Hope", "2026-12-06 10:00").await;
    let asset = add_asset(&mut tx, calendar, "Still", "graphic").await;
    sqlx::query!(
        "UPDATE calendars SET folder_path = 'main' WHERE pkid = $1",
        calendar
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query!(
        "UPDATE series SET folder_path = 'main/sun' WHERE pkid = $1",
        series
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query!(
        "UPDATE videos SET folder_path = 'main/sun/E012_hope',
                project_path = 'main/sun/E012_hope/project/sun_E012.kdenlive' WHERE pkid = $1",
        video
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query!(
        "UPDATE assets SET file_path = 'main/sun/E012_hope/media/a.png' WHERE pkid = $1",
        asset
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // The admin page lists it, and nothing has changed yet.
    let (admin_id, mut admin) = admin_browser(&pool, "ann").await;
    let page = admin.get(upgrade::PATH).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("main/sun/E012_hope"), "{}", page.body);
    assert!(page.body.contains("main/sun/E012/hope"), "{}", page.body);
    assert!(old.is_dir());
    // Not for anyone else.
    let (_, mut plain) = plain_browser(&pool, "bob").await;
    assert_eq!(plain.get(upgrade::PATH).await.status, StatusCode::FORBIDDEN);

    let mut conn = pool.acquire().await.unwrap();
    let steps = upgrade::plan(&mut conn, &root_text).await.unwrap();
    assert_eq!(steps.len(), 1, "{steps:?}");
    assert_eq!(
        steps[0].folder,
        Some(("main/sun/E012_hope".into(), "main/sun/E012/hope".into()))
    );
    assert!(steps[0].project.is_some());
    drop(conn);

    let done = upgrade::apply(
        &pool,
        Some(admin_id),
        &RequestMeta::server("test"),
        &root_text,
        &steps,
    )
    .await
    .unwrap();
    assert!(done.iter().all(|d| d.ok), "{done:?}");

    let new = root.join("main/sun/E012/hope");
    assert!(!old.exists() && new.join("media/a.png").is_file());
    // The old project is still there, as it was; the video points at the relative copy.
    assert_eq!(
        std::fs::read_to_string(new.join("project/sun_E012.kdenlive")).unwrap(),
        old_xml
    );
    let row = sqlx::query!(
        "SELECT v.folder_path, v.project_path, a.file_path
           FROM videos v, assets a WHERE v.pkid = $1 AND a.pkid = $2",
        video,
        asset
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(row.folder_path.as_deref(), Some("main/sun/E012/hope"));
    assert_eq!(
        row.project_path.as_deref(),
        Some("main/sun/E012/hope/sun_hope.kdenlive")
    );
    assert_eq!(
        row.file_path.as_deref(),
        Some("main/sun/E012/hope/media/a.png")
    );
    let copy = std::fs::read_to_string(new.join("sun_hope.kdenlive")).unwrap();
    assert!(!copy.contains(&root_text), "{copy}");
    assert!(copy.contains(">media/a.png<"), "{copy}");
    assert!(copy.contains(">project/cache/1<"), "{copy}");
    assert_eq!(
        kdenlive::template_version(&copy),
        Some(kdenlive::TEMPLATE_VERSION)
    );
    let used = kdenlive::used_files(&copy, &new.join("sun_hope.kdenlive")).unwrap();
    assert_eq!(used, vec![new.join("media/a.png")]);
    // The folder says it is in the new layout now.
    let note = std::fs::read_to_string(new.join("media-calendar.toml")).unwrap();
    assert!(note.lines().any(|l| l == "layout = 2"), "{note}");
    assert!(note.lines().any(|l| l == "format = 1"), "{note}");
    // Who did it is in the audit log.
    let logged: i64 = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM audit_events
            WHERE object_type = 'videos' AND object_id = $1 AND actor_user_id = $2"#,
        video,
        admin_id
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(logged >= 1);

    // Again: nothing to do.
    let mut conn = pool.acquire().await.unwrap();
    assert!(upgrade::plan(&mut conn, &root_text)
        .await
        .unwrap()
        .is_empty());
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn only_old_style_folders_get_a_new_place() {
    assert_eq!(
        upgrade::new_folder("main/sun/E012_advent-hope").as_deref(),
        Some("main/sun/E012/advent-hope")
    );
    assert_eq!(
        upgrade::new_folder("main/sun/2026-12-24_christmas-eve").as_deref(),
        Some("main/sun/2026-12-24/christmas-eve")
    );
    assert_eq!(upgrade::new_folder("main/sun/E012/hope"), None);
    assert_eq!(upgrade::new_folder("main/sun/special"), None);
}
