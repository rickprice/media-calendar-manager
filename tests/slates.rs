//! Shoot slates: a shoot's page shows its slate (a QR code, and a link that fills in
//! field-label-tools' timecode page), and the reader finds slates in footage on the NAS, a QR
//! code in a clip or photo or timecode in sound, and files each find with its shoot.

mod common;

use std::{path::Path, process::Command};

use axum::http::StatusCode;
use common::*;
use field_label::{
    ltc::{LtcGenerator, MetadataSource},
    LabelPayload,
};
use media_calendar_manager::{
    folders::{self, Owner},
    slates,
};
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

fn have_ffmpeg() -> bool {
    slates::have_ffmpeg()
}

/// The label as a QR code picture, big and with a quiet zone, like a slate held up to a camera.
fn qr_png(label: &LabelPayload, file: &Path) {
    let code =
        qrcode::QrCode::with_error_correction_level(label.to_json(), qrcode::EcLevel::H).unwrap();
    let picture = code
        .render::<image::Luma<u8>>()
        .min_dimensions(640, 640)
        .build();
    picture.save(file).unwrap();
}

fn ffmpeg(args: &[&str]) {
    let done = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-y"])
        .args(args)
        .status()
        .unwrap();
    assert!(done.success(), "ffmpeg {args:?}");
}

/// A three-second clip of the picture at `png`.
fn clip_of(png: &Path, file: &Path) {
    ffmpeg(&[
        "-loop",
        "1",
        "-i",
        png.to_str().unwrap(),
        "-t",
        "3",
        "-r",
        "25",
        "-vf",
        "pad=1280:720:(ow-iw)/2:(oh-ih)/2:color=white,format=yuv420p",
        "-c:v",
        "libx264",
        file.to_str().unwrap(),
    ]);
}

/// A clip with no slate in it.
fn plain_clip(file: &Path) {
    ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "testsrc=size=640x360:rate=25:duration=2",
        "-pix_fmt",
        "yuv420p",
        "-c:v",
        "libx264",
        file.to_str().unwrap(),
    ]);
}

/// A sound recorder's WAV that heard the slate's timecode for four seconds.
fn timecode_wav(label: &LabelPayload, file: &Path) {
    let source: MetadataSource =
        std::sync::Arc::new(std::sync::Mutex::new(label.timecode_json().into_bytes()));
    let mut generator = LtcGenerator::new(48_000.0, 25.0, false, 10, 0, 0, 0).with_metadata(source);
    let raw: Vec<u8> = (0..48_000 * 4)
        .flat_map(|_| generator.next_sample().to_le_bytes())
        .collect();
    let raw_file = file.with_extension("f32");
    std::fs::write(&raw_file, raw).unwrap();
    ffmpeg(&[
        "-f",
        "f32le",
        "-ar",
        "48000",
        "-ac",
        "1",
        "-i",
        raw_file.to_str().unwrap(),
        "-c:a",
        "pcm_s16le",
        file.to_str().unwrap(),
    ]);
    std::fs::remove_file(raw_file).unwrap();
}

async fn found_id(pool: &PgPool, path: &str) -> Uuid {
    sqlx::query_scalar!("SELECT pkid FROM found_files WHERE path = $1", path)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test]
async fn a_shoot_has_a_slate_and_its_footage_is_filed_by_it(pool: PgPool) {
    let root = std::env::temp_dir().join(format!("mcm-slates-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let root_text = root.to_str().unwrap().to_string();
    let (_, mut admin) = admin_browser(&pool, "ann").await;
    submit(
        &mut admin,
        "/admin/settings",
        "/admin/settings",
        &[("file_root", &root_text)],
    )
    .await;
    // The slate page's address must be a web address.
    let page = submit(
        &mut admin,
        "/admin/settings",
        "/admin/settings/slate-page",
        &[("slate_page_url", "javascript:alert(1)")],
    )
    .await;
    assert!(
        page.body.contains("starting with https://"),
        "{}",
        page.body
    );
    let page = submit(
        &mut admin,
        "/admin/settings",
        "/admin/settings/slate-page",
        &[(
            "slate_page_url",
            "https://tools.example.org/slate/index.html",
        )],
    )
    .await;
    assert_eq!(page.location.as_deref(), Some("/admin/settings?saved=1"));

    let (dana_id, mut dana) = plain_browser(&pool, "dana").await;
    let (_, mut sam) = plain_browser(&pool, "sam").await;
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
    let video = add_video(&mut tx, series, "Advent hope", "2026-12-20 10:00").await;
    folders::suggest(&mut tx, Owner::Video, video)
        .await
        .unwrap();
    let shoot = add_appointment(
        &mut tx,
        video,
        "Sermon & choir",
        "2026-12-10 15:00Z",
        "2026-12-10 17:00Z",
    )
    .await
    .unwrap();
    sqlx::query!(
        "UPDATE appointments SET location = 'Studio A' WHERE pkid = $1",
        shoot
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    folders::suggest(&mut tx, Owner::Appointment, shoot)
        .await
        .unwrap();
    grant_on_calendar(
        &mut tx,
        dana_id,
        calendar,
        &["appointments", "found_files", "assets"],
        true,
    )
    .await;
    tx.commit().await.unwrap();
    let (number, shoot_folder) = sqlx::query!(
        r#"SELECT slate_number, folder_path AS "folder_path!" FROM appointments WHERE pkid = $1"#,
        shoot
    )
    .fetch_one(&pool)
    .await
    .map(|r| (r.slate_number, r.folder_path))
    .unwrap();

    // ===== The slate =====
    let page = dana.get(&format!("/appointments/{shoot}")).await;
    assert!(
        page.body.contains(&format!("/appointments/{shoot}/slate")),
        "{}",
        page.body
    );
    let page = dana.get(&format!("/appointments/{shoot}/slate")).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(
        page.body
            .contains(&format!("Slate {number}: Sermon &#38; choir")),
        "{}",
        page.body
    );
    assert!(
        page.body.contains(&format!(
            "https://tools.example.org/slate/index.html?client=Main%20brand&#38;\
             project=Advent%20hope&#38;location=Studio%20A&#38;id={number}&#38;\
             name=Sermon%20%26%20choir"
        )),
        "{}",
        page.body
    );
    let svg = dana.get(&format!("/appointments/{shoot}/slate.svg")).await;
    assert_eq!(svg.content_type.as_deref(), Some("image/svg+xml"));
    assert!(svg.body.contains("<svg"));
    // Someone who can't see the shoot sees no slate either.
    assert_eq!(
        sam.get(&format!("/appointments/{shoot}/slate"))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        sam.get(&format!("/appointments/{shoot}/slate.svg"))
            .await
            .status,
        StatusCode::FORBIDDEN
    );

    // ===== Footage that carries it =====
    let label = LabelPayload {
        client: "Main brand".into(),
        project: "Advent hope".into(),
        location: "Studio A".into(),
        id: number as u64,
        name: "Sermon & choir".into(),
        timestamp_utc: "2026-12-10T15:02:00Z".into(),
        extra: Default::default(),
    };
    let unknown = LabelPayload {
        id: 999_999,
        ..label.clone()
    };
    let inbox = root.join("main-brand/inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    let media = have_ffmpeg();
    qr_png(&label, &inbox.join("IMG_0001.png"));
    qr_png(&unknown, &inbox.join("other/IMG_0100.png").tap_dir());
    std::fs::write(inbox.join("sheets/notes.txt").tap_dir(), b"call sheet").unwrap();
    if media {
        let slate_png = root.join("slate.png");
        qr_png(&label, &slate_png);
        clip_of(&slate_png, &inbox.join("C0001.mp4"));
        plain_clip(&inbox.join("C0002.mp4"));
        timecode_wav(&label, &inbox.join("ZOOM0001.WAV"));
    } else {
        eprintln!("ffmpeg not installed: only photos are read");
    }

    let page = submit(&mut dana, "/found-files", "/found-files/scan", &[]).await;
    assert!(page.location.is_some(), "{}", page.body);
    // The scan reads slates in the background; read them here to know when it's done.
    slates::read_pending(&pool, &meta()).await.unwrap();

    let shoot_of = |path: &'static str| {
        let pool = pool.clone();
        async move {
            sqlx::query!(
                r#"SELECT s.appointment_id, s.follows AS "follows!"
                     FROM found_file_shoots s JOIN found_files f ON f.pkid = s.found_file_id
                    WHERE f.path = $1"#,
                path
            )
            .fetch_optional(&pool)
            .await
            .unwrap()
            .map(|r| (r.appointment_id, r.follows))
        }
    };
    assert_eq!(
        shoot_of("main-brand/inbox/IMG_0001.png").await,
        Some((Some(shoot), false))
    );
    // A slate no shoot has files nothing, and isn't a shoot of its own.
    assert_eq!(shoot_of("main-brand/inbox/other/IMG_0100.png").await, None);
    let unknown_read = sqlx::query!(
        "SELECT s.from_qr, s.label->>'id' AS id FROM found_file_slates s
           JOIN found_files f ON f.pkid = s.found_file_id
          WHERE f.path = 'main-brand/inbox/other/IMG_0100.png'"
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(unknown_read.from_qr, Some(true));
    assert_eq!(unknown_read.id.as_deref(), Some("999999"));
    // A file with nothing to read is marked read, with no slate.
    let notes = sqlx::query_scalar!(
        "SELECT s.label IS NULL FROM found_file_slates s
           JOIN found_files f ON f.pkid = s.found_file_id
          WHERE f.path = 'main-brand/inbox/sheets/notes.txt'"
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(notes, Some(true));
    if media {
        let read = sqlx::query!(
            r#"SELECT f.path, s.from_qr FROM found_file_slates s
                 JOIN found_files f ON f.pkid = s.found_file_id
                WHERE f.path IN ('main-brand/inbox/C0001.mp4', 'main-brand/inbox/ZOOM0001.WAV')
                ORDER BY f.path"#
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        // The clip's slate is its QR code; the recorder's is the timecode it heard.
        assert_eq!(read[0].from_qr, Some(true), "{}", read[0].path);
        assert_eq!(read[1].from_qr, Some(false), "{}", read[1].path);
        assert_eq!(
            shoot_of("main-brand/inbox/ZOOM0001.WAV").await,
            Some((Some(shoot), false))
        );
        // The clip after the slate clip follows it.
        assert_eq!(
            shoot_of("main-brand/inbox/C0002.mp4").await,
            Some((Some(shoot), true))
        );
    }
    // A find filed by slate guesses the shoot's video.
    let guessed = sqlx::query_scalar!(
        "SELECT video_id FROM found_files WHERE path = 'main-brand/inbox/IMG_0001.png'"
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(guessed, Some(video));

    let list = dana.get("/found-files").await;
    assert!(list.body.contains("Sermon &#38; choir"), "{}", list.body);
    let photo = found_id(&pool, "main-brand/inbox/IMG_0001.png").await;
    let page = dana.get(&format!("/found-files/{photo}")).await;
    assert!(page.body.contains("QR code"), "{}", page.body);
    assert!(
        page.body.contains("Move into the shoot&#39;s folder")
            || page.body.contains("Move into the shoot's folder"),
        "{}",
        page.body
    );

    // ===== Moving inbox finds into the shoot =====
    let mut ids = vec![
        found_id(&pool, "main-brand/inbox/IMG_0001.png").await,
        found_id(&pool, "main-brand/inbox/sheets/notes.txt").await,
        found_id(&pool, "main-brand/inbox/other/IMG_0100.png").await,
    ];
    if media {
        for path in [
            "main-brand/inbox/C0001.mp4",
            "main-brand/inbox/C0002.mp4",
            "main-brand/inbox/ZOOM0001.WAV",
        ] {
            ids.push(found_id(&pool, path).await);
        }
    }
    let csrf = dana.get("/found-files").await.csrf_token();
    let mut fields = vec![("csrf_token", csrf.clone()), ("action", "file".to_string())];
    fields.extend(ids.iter().map(|id| ("ids", id.to_string())));
    let fields: Vec<(&str, &str)> = fields.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let page = dana.post("/found-files/bulk", &fields).await;
    let moved = if media { 4 } else { 1 };
    assert_eq!(
        page.location.as_deref(),
        Some(format!("/found-files?filed={moved}").as_str()),
        "{}",
        page.body
    );
    let photo_path = format!("{shoot_folder}/stills/IMG_0001.png");
    assert!(root.join(&photo_path).is_file());
    assert!(!inbox.join("IMG_0001.png").exists());
    // Files no shoot's slate names stay in the inbox.
    assert!(inbox.join("sheets/notes.txt").is_file());
    assert!(inbox.join("other/IMG_0100.png").is_file());
    let path = sqlx::query_scalar!("SELECT path FROM found_files WHERE pkid = $1", photo)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(path, photo_path);
    if media {
        for file in ["C0001.mp4", "C0002.mp4", "ZOOM0001.WAV"] {
            assert!(
                root.join(format!("{shoot_folder}/media/{file}")).is_file(),
                "{file}"
            );
        }
    }
    // A new look finds nothing new: the moved files are the same finds.
    let page = submit(&mut dana, "/found-files", "/found-files/scan", &[]).await;
    assert_eq!(
        page.location.as_deref(),
        Some("/found-files?found=0&added=0&paper_filed=0&paper_left=0&paper_waiting=0")
    );

    // ===== Added as an asset, it belongs to the shoot =====
    let kind = sqlx::query_scalar!("SELECT pkid FROM asset_kinds WHERE code = 'photo'")
        .fetch_one(&pool)
        .await
        .unwrap();
    let page = submit(
        &mut dana,
        &format!("/found-files/{photo}"),
        &format!("/found-files/{photo}/add"),
        &[
            ("name", "Slate photo"),
            ("kind_id", &kind.to_string()),
            ("video_id", &video.to_string()),
        ],
    )
    .await;
    let asset: Uuid = page
        .location
        .as_deref()
        .and_then(|l| l.strip_prefix("/assets/"))
        .and_then(|id| id.parse().ok())
        .unwrap_or_else(|| panic!("{}", page.body));
    let on_shoot = sqlx::query_scalar!("SELECT appointment_id FROM assets WHERE pkid = $1", asset)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(on_shoot, Some(shoot));

    // The slate page lists what it filed.
    let page = dana.get(&format!("/appointments/{shoot}/slate")).await;
    assert!(page.body.contains(&photo_path), "{}", page.body);
    std::fs::remove_dir_all(&root).unwrap();
}

#[sqlx::test]
async fn every_shoot_has_its_own_slate_number(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let calendar = add_calendar(&mut tx, "Main brand").await;
    let channel = add_channel(&mut tx, calendar, "YouTube main", "0", None)
        .await
        .unwrap();
    let series = add_series(&mut tx, channel, "Sunday Service", "America/Toronto")
        .await
        .unwrap();
    let video = add_video(&mut tx, series, "Advent hope", "2026-12-20 10:00").await;
    let a = add_appointment(
        &mut tx,
        video,
        "A",
        "2026-12-10 15:00Z",
        "2026-12-10 16:00Z",
    )
    .await
    .unwrap();
    let b = add_appointment(
        &mut tx,
        video,
        "B",
        "2026-12-11 15:00Z",
        "2026-12-11 16:00Z",
    )
    .await
    .unwrap();
    let numbers = sqlx::query_scalar!(
        "SELECT slate_number FROM appointments WHERE pkid = ANY($1) ORDER BY name",
        &[a, b]
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert_ne!(numbers[0], numbers[1]);
    // Set once: GENERATED ALWAYS, so nobody types or changes it (the query macros refuse even
    // to compile an UPDATE of it).
}

#[sqlx::test]
async fn a_read_slate_always_says_where_it_came_from(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let calendar = add_calendar(&mut tx, "Main brand").await;
    let found = sqlx::query_scalar!(
        "INSERT INTO found_files (calendar_id, path, size_bytes, modified_at)
         VALUES ($1, 'main-brand/inbox/a.mov', 1, now()) RETURNING pkid",
        calendar
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let refused = refusal(
        sqlx::query!(
            r#"INSERT INTO found_file_slates (found_file_id, label) VALUES ($1, '{"id": 1}')"#,
            found
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(
        refused.contains("found_file_slates_label_has_source"),
        "{refused}"
    );
}

trait TapDir {
    /// Makes the file's folder, and gives the path back.
    fn tap_dir(self) -> Self;
}

impl TapDir for std::path::PathBuf {
    fn tap_dir(self) -> Self {
        std::fs::create_dir_all(self.parent().unwrap()).unwrap();
        self
    }
}

/// A camera card that fills one numbered folder carries on in the next (DCIM/100CANON, then
/// 101CANON): a slate in the first counts for the photos in the second, until the next slate.
#[sqlx::test]
async fn a_slate_carries_on_when_the_card_rolls_over_to_the_next_folder(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let calendar = add_calendar(&mut tx, "Main brand").await;
    let channel = add_channel(&mut tx, calendar, "YouTube main", "0", None)
        .await
        .unwrap();
    let series = add_series(&mut tx, channel, "Sunday Service", "America/Toronto")
        .await
        .unwrap();
    let video = add_video(&mut tx, series, "Advent hope", "2026-12-20 10:00").await;
    let first = add_appointment(
        &mut tx,
        video,
        "A",
        "2026-12-10 15:00Z",
        "2026-12-10 16:00Z",
    )
    .await
    .unwrap();
    let second = add_appointment(
        &mut tx,
        video,
        "B",
        "2026-12-11 15:00Z",
        "2026-12-11 16:00Z",
    )
    .await
    .unwrap();
    let card = "main-brand/inbox/stills/A001/DCIM";
    let mut ids = std::collections::HashMap::new();
    for file in [
        "100CANON/IMG_9998.CR3",
        "100CANON/IMG_9999.CR3",
        "101CANON/IMG_0001.CR3",
        "101CANON/IMG_0002.CR3",
        "102CANON/IMG_0001.CR3",
        "102CANON/IMG_0002.CR3",
    ] {
        let id = sqlx::query_scalar!(
            "INSERT INTO found_files (calendar_id, path, size_bytes, modified_at)
             VALUES ($1, $2, 1, now()) RETURNING pkid",
            calendar,
            format!("{card}/{file}")
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        ids.insert(file, id);
    }
    // Slates in 100CANON/IMG_9998 (shoot A) and 102CANON/IMG_0001 (shoot B).
    for (file, shoot) in [
        ("100CANON/IMG_9998.CR3", first),
        ("102CANON/IMG_0001.CR3", second),
    ] {
        sqlx::query!(
            r#"INSERT INTO found_file_slates (found_file_id, from_qr, label, appointment_id)
               VALUES ($1, TRUE, '{"id": 1}', $2)"#,
            ids[file],
            shoot
        )
        .execute(&mut *tx)
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
    let shoot_of = |file: &'static str| {
        let pool = pool.clone();
        let id = ids[file];
        async move {
            sqlx::query_scalar!(
                "SELECT appointment_id FROM found_file_shoots WHERE found_file_id = $1",
                id
            )
            .fetch_optional(&pool)
            .await
            .unwrap()
            .flatten()
        }
    };
    assert_eq!(shoot_of("100CANON/IMG_9999.CR3").await, Some(first));
    assert_eq!(shoot_of("101CANON/IMG_0001.CR3").await, Some(first));
    assert_eq!(shoot_of("101CANON/IMG_0002.CR3").await, Some(first));
    assert_eq!(shoot_of("102CANON/IMG_0001.CR3").await, Some(second));
    assert_eq!(shoot_of("102CANON/IMG_0002.CR3").await, Some(second));
}
