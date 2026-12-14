//! Found files: the scanner lists new files on the NAS with guessed videos and kinds; people
//! with the Found files screen add, match or ignore them, several at once too; folders set to
//! add by themselves do; admins say which folder holds which kind.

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

fn put(root: &std::path::Path, path: &str, bytes: &[u8]) {
    let file = root.join(path);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, bytes).unwrap();
}

async fn found_id(pool: &PgPool, path: &str) -> Uuid {
    sqlx::query_scalar!("SELECT pkid FROM found_files WHERE path = $1", path)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test]
async fn new_files_on_the_nas_become_assets_when_someone_says_so(pool: PgPool) {
    let root = std::env::temp_dir().join(format!("mcm-found-{}", Uuid::new_v4()));
    let root_text = root.to_str().unwrap().to_string();
    let (_, mut admin) = admin_browser(&pool, "ann").await;
    submit(
        &mut admin,
        "/admin/settings",
        "/admin/settings",
        &[("file_root", &root_text)],
    )
    .await;

    let (dana_id, mut dana) = plain_browser(&pool, "dana").await;
    let (vic_id, mut vic) = plain_browser(&pool, "vic").await;
    let mut tx = audit_tx(&pool).await;
    let calendar = add_calendar(&mut tx, "Main brand").await;
    folders::suggest(&mut tx, Owner::Calendar, calendar)
        .await
        .unwrap();
    let other = add_calendar(&mut tx, "Other").await;
    folders::suggest(&mut tx, Owner::Calendar, other)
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
    let thumb_asset = add_asset(&mut tx, calendar, "YouTube thumbnail", "thumbnail").await;
    sqlx::query!(
        "INSERT INTO video_assets (calendar_id, video_id, asset_id) VALUES ($1, $2, $3)",
        calendar,
        video,
        thumb_asset
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let known = add_asset(&mut tx, calendar, "Known", "music").await;
    sqlx::query!(
        "UPDATE assets SET file_path = 'main-brand/library/music/known.wav' WHERE pkid = $1",
        known
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query!("UPDATE found_file_folders SET auto_add = TRUE WHERE folder = 'library/sfx'")
        .execute(&mut *tx)
        .await
        .unwrap();
    grant_on_calendar(&mut tx, dana_id, calendar, &["found_files", "assets"], true).await;
    grant_on_calendar(&mut tx, vic_id, calendar, &["found_files"], false).await;
    tx.commit().await.unwrap();

    let episode = "main-brand/sunday-service/E012_hope";
    put(&root, "main-brand/library/music/theme.wav", b"RIFF");
    put(&root, "main-brand/library/music/known.wav", b"RIFF");
    put(&root, "main-brand/library/sfx/boom.wav", b"RIFF");
    put(&root, "main-brand/inbox/mystery.mov", b"mov");
    put(&root, "main-brand/paperwork/release.pdf", b"%PDF");
    put(
        &root,
        &format!("{episode}/thumbnails/thumb.png"),
        b"\x89PNG",
    );
    put(&root, &format!("{episode}/project/cut.kdenlive"), b"<mlt/>");
    put(&root, "other/library/music/secret.wav", b"RIFF");
    put(&root, "_company/fonts/font.ttf", b"font");

    // Seeing the list isn't enough to look for files.
    assert_eq!(vic.get("/found-files").await.status, StatusCode::OK);
    let page = submit(&mut vic, "/found-files", "/found-files/scan", &[]).await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);

    let page = submit(&mut dana, "/found-files", "/found-files/scan", &[]).await;
    assert_eq!(
        page.location.as_deref(),
        Some("/found-files?found=4&added=1&paper_filed=0&paper_left=0&paper_waiting=0"),
        "{}",
        page.body
    );
    let page = dana.get("/found-files?found=4&added=1").await;
    for shown in ["theme.wav", "mystery.mov", "thumb.png"] {
        assert!(page.body.contains(shown), "{shown}: {}", page.body);
    }
    for hidden in [
        "secret.wav",
        "known.wav",
        "boom.wav",
        "release.pdf",
        "cut.kdenlive",
        "font.ttf",
    ] {
        assert!(!page.body.contains(hidden), "{hidden}");
    }

    // The sound effect added itself, recorded as the server's.
    let boom = sqlx::query!(
        r#"SELECT a.pkid, k.code FROM assets a JOIN asset_kinds k ON k.pkid = a.kind_id
            WHERE a.file_path = 'main-brand/library/sfx/boom.wav' AND a.name = 'boom'"#
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(boom.code, "sfx");
    let by_server: i64 = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM audit_events
            WHERE object_type = 'assets' AND object_id = $1 AND actor_user_id IS NULL"#,
        boom.pkid
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(by_server, 1);

    // The thumbnail was found in the episode: matched to the asset waiting for it.
    let thumb = found_id(&pool, &format!("{episode}/thumbnails/thumb.png")).await;
    let page = dana.get(&format!("/found-files/{thumb}")).await;
    assert!(page.body.contains("Hope"), "{}", page.body);
    assert!(page.body.contains("Thumbnail"));
    assert!(page
        .body
        .contains(&format!("<img src=\"/found-files/{thumb}/file\"")));
    assert!(page.body.contains("YouTube thumbnail"));
    let page = dana.get(&format!("/found-files/{thumb}/file")).await;
    assert_eq!(page.bytes, b"\x89PNG");
    let page = submit(
        &mut dana,
        &format!("/found-files/{thumb}"),
        &format!("/found-files/{thumb}/match"),
        &[("asset_id", &thumb_asset.to_string())],
    )
    .await;
    assert_eq!(
        page.location.as_deref(),
        Some(format!("/assets/{thumb_asset}").as_str())
    );
    let path: Option<String> =
        sqlx::query_scalar!("SELECT file_path FROM assets WHERE pkid = $1", thumb_asset)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(path, Some(format!("{episode}/thumbnails/thumb.png")));

    // Several at once: a file with no kind guessed needs one picked.
    let theme = found_id(&pool, "main-brand/library/music/theme.wav").await;
    let mystery = found_id(&pool, "main-brand/inbox/mystery.mov").await;
    let (theme_text, mystery_text) = (theme.to_string(), mystery.to_string());
    let ticked = [
        ("ids", theme_text.as_str()),
        ("ids", mystery_text.as_str()),
        ("action", "add"),
    ];
    let page = submit(&mut dana, "/found-files", "/found-files/bulk", &ticked).await;
    assert_eq!(page.location.as_deref(), Some("/found-files?error=no_kind"));
    // Vic may look but not act.
    let page = submit(&mut vic, "/found-files", "/found-files/bulk", &ticked).await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);
    let b_roll: String = sqlx::query_scalar!(
        r#"SELECT pkid::text AS "pkid!" FROM asset_kinds WHERE code = 'b_roll'"#
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let mut with_kind = ticked.to_vec();
    with_kind.push(("kind_id", &b_roll));
    let page = submit(&mut dana, "/found-files", "/found-files/bulk", &with_kind).await;
    assert_eq!(page.location.as_deref(), Some("/found-files?added=2"));
    let kinds: Vec<(String, String)> = sqlx::query!(
        r#"SELECT a.name, k.code FROM assets a JOIN asset_kinds k ON k.pkid = a.kind_id
            WHERE a.file_path IN ('main-brand/library/music/theme.wav', 'main-brand/inbox/mystery.mov')
            ORDER BY a.name"#
    )
    .fetch_all(&pool)
    .await
    .unwrap()
    .into_iter()
    .map(|r| (r.name, r.code))
    .collect();
    assert_eq!(
        kinds,
        [
            ("mystery".to_string(), "b_roll".to_string()),
            ("theme".to_string(), "music".to_string())
        ]
    );

    // Found again: nothing new. A new file can be ignored, and stays ignored.
    put(&root, "main-brand/inbox/junk.mov", b"mov");
    let page = submit(&mut dana, "/found-files", "/found-files/scan", &[]).await;
    assert_eq!(
        page.location.as_deref(),
        Some("/found-files?found=1&added=0&paper_filed=0&paper_left=0&paper_waiting=0")
    );
    let junk = found_id(&pool, "main-brand/inbox/junk.mov").await;
    let page = submit(
        &mut vic,
        &format!("/found-files/{junk}"),
        &format!("/found-files/{junk}/ignore"),
        &[],
    )
    .await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);
    let page = submit(
        &mut dana,
        &format!("/found-files/{junk}"),
        &format!("/found-files/{junk}/ignore"),
        &[],
    )
    .await;
    assert_eq!(page.location.as_deref(), Some("/found-files?ignored=1"));
    assert!(!dana.get("/found-files").await.body.contains("junk.mov"));
    let page = submit(&mut dana, "/found-files", "/found-files/scan", &[]).await;
    assert_eq!(
        page.location.as_deref(),
        Some("/found-files?found=0&added=0&paper_filed=0&paper_left=0&paper_waiting=0")
    );

    // Another calendar's finds aren't theirs to see.
    let secret = found_id(&pool, "other/library/music/secret.wav").await;
    assert_eq!(
        dana.get(&format!("/found-files/{secret}")).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        dana.get(&format!("/found-files/{secret}/file"))
            .await
            .status,
        StatusCode::FORBIDDEN
    );

    std::fs::remove_dir_all(&root).unwrap();
}

#[sqlx::test]
async fn admins_say_which_folder_holds_which_kind(pool: PgPool) {
    let (_, mut admin) = admin_browser(&pool, "ann").await;
    let voiceover: String = sqlx::query_scalar!(
        r#"SELECT pkid::text AS "pkid!" FROM asset_kinds WHERE code = 'voiceover'"#
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let page = submit(
        &mut admin,
        "/admin/file-folders/new",
        "/admin/file-folders",
        &[("folder", "\\library\\voice\\"), ("kind_id", &voiceover)],
    )
    .await;
    assert!(page.status.is_redirection(), "{}", page.body);
    let saved: i64 = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM found_file_folders WHERE folder = 'library/voice'"#
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(saved, 1);

    // Adding by itself needs a kind to add as.
    let page = submit(
        &mut admin,
        "/admin/file-folders/new",
        "/admin/file-folders",
        &[("folder", "inbox"), ("auto_add", "true")],
    )
    .await;
    assert!(page.body.contains("needs a kind"), "{}", page.body);

    let (_, mut plain) = plain_browser(&pool, "bob").await;
    assert_eq!(
        plain.get("/admin/file-folders").await.status,
        StatusCode::FORBIDDEN
    );
}

/// A copied MXF card lists its clips (as A-roll, from `shoots`) and none of the camera's
/// metadata, thumbnails, proxies or voice memos.
#[sqlx::test]
async fn mxf_cards_list_only_their_clips(pool: PgPool) {
    use media_calendar_manager::found_files::{load_rules, walk};

    let root = std::env::temp_dir().join(format!("mcm-mxf-{}", Uuid::new_v4()));
    let roll = "main-brand/shoots/2026/2026-12-05_interview/A-cam";
    for file in [
        "A001/XDROOT/Clip/C0001.MXF",
        "A001/XDROOT/General/Sony/index.xml",
        "A001/XDROOT/Sub/C0001S03.MXF",
        "A001/XDROOT/Thmbnl/C0001T01.JPG",
        "A001/XDROOT/Edit/E0001E01.SMI",
        "A001/XDROOT/Take/T0001.SMI",
        "A002/CONTENTS/VIDEO/0001AB.MXF",
        "A002/CONTENTS/AUDIO/0001AB00.MXF",
        "A002/CONTENTS/CLIP/0001AB.XML",
        "A002/CONTENTS/ICON/0001AB.BMP",
        "A002/CONTENTS/PROXY/0001AB.MP4",
        "A002/CONTENTS/VOICE/0001AB00.WAV",
    ] {
        put(&root, &format!("{roll}/{file}"), b"mxf");
    }

    let mut conn = pool.acquire().await.unwrap();
    let rules = load_rules(&mut conn).await.unwrap();
    let a_roll = sqlx::query_scalar!("SELECT pkid FROM asset_kinds WHERE code = 'a_roll'")
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    let mut seen = walk(&root, "main-brand", &rules);
    seen.sort_by(|a, b| a.path.cmp(&b.path));
    let listed: Vec<(&str, Option<Uuid>)> = seen
        .iter()
        .map(|s| (s.path.strip_prefix(roll).unwrap(), s.kind_id))
        .collect();
    assert_eq!(
        listed,
        [
            ("/A001/XDROOT/Clip/C0001.MXF", Some(a_roll)),
            ("/A002/CONTENTS/AUDIO/0001AB00.MXF", Some(a_roll)),
            ("/A002/CONTENTS/VIDEO/0001AB.MXF", Some(a_roll)),
        ]
    );
    std::fs::remove_dir_all(root).unwrap();
}
