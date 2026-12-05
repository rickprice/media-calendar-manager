//! Which camera made each file: the reader reads the make, model and serial a file carries
//! (a camera card's clip XML, a photo's EXIF), and the find, and the asset made from it, name
//! the piece of gear: by serial number, else the one piece of that model packed for its shoot.

mod common;

use std::io::Cursor;

use common::*;
use field_label::LabelPayload;
use media_calendar_manager::{
    cameras,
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

fn put(root: &std::path::Path, path: &str, bytes: &[u8]) {
    let file = root.join(path);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, bytes).unwrap();
}

/// A little-endian TIFF block holding only Make and Model, as a camera writes in EXIF.
fn exif_tiff(make: &str, model: &str) -> Vec<u8> {
    let strings = [(0x010Fu16, make), (0x0110u16, model)];
    let mut out = b"II*\0".to_vec();
    out.extend(8u32.to_le_bytes());
    let entries = strings.len() as u16;
    out.extend(entries.to_le_bytes());
    let mut data_at = 8 + 2 + 12 * strings.len() as u32 + 4;
    let mut data = Vec::new();
    for (tag, text) in strings {
        let mut bytes = text.as_bytes().to_vec();
        bytes.push(0);
        out.extend(tag.to_le_bytes());
        out.extend(2u16.to_le_bytes()); // ASCII
        out.extend((bytes.len() as u32).to_le_bytes());
        out.extend(data_at.to_le_bytes());
        data_at += bytes.len() as u32;
        data.extend(bytes);
    }
    out.extend(0u32.to_le_bytes());
    out.extend(data);
    out
}

/// A JPEG of the label's QR code (a photo of the slate) whose EXIF names the camera.
fn slate_photo(label: &LabelPayload, make: &str, model: &str) -> Vec<u8> {
    let code =
        qrcode::QrCode::with_error_correction_level(label.to_json(), qrcode::EcLevel::H).unwrap();
    let picture = code
        .render::<image::Luma<u8>>()
        .min_dimensions(640, 640)
        .build();
    let mut jpeg = Vec::new();
    picture
        .write_to(&mut Cursor::new(&mut jpeg), image::ImageFormat::Jpeg)
        .unwrap();
    let mut app1 = b"Exif\0\0".to_vec();
    app1.extend(exif_tiff(make, model));
    let mut out = vec![0xFF, 0xD8, 0xFF, 0xE1];
    out.extend(((app1.len() + 2) as u16).to_be_bytes());
    out.extend(app1);
    out.extend(&jpeg[2..]); // the rest, after its own start-of-image marker
    out
}

const SONY_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<NonRealTimeMeta xmlns="urn:schemas-professionalDisc:nonRealTimeMeta:ver.2.20">
  <Device manufacturer="Sony" modelName="ILME-FX3" serialNo="5012345"/>
</NonRealTimeMeta>"#;

async fn found_id(pool: &PgPool, path: &str) -> Uuid {
    sqlx::query_scalar!("SELECT pkid FROM found_files WHERE path = $1", path)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn matched(pool: &PgPool, path: &str) -> Option<Uuid> {
    sqlx::query_scalar!(
        "SELECT m.camera_id FROM found_file_camera_matches m
           JOIN found_files f ON f.pkid = m.found_file_id
          WHERE f.path = $1",
        path
    )
    .fetch_optional(pool)
    .await
    .unwrap()
    .flatten()
}

#[sqlx::test]
async fn found_footage_names_the_camera_that_made_it(pool: PgPool) {
    let root = std::env::temp_dir().join(format!("mcm-cameras-{}", Uuid::new_v4()));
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
    let (dana_id, mut dana) = plain_browser(&pool, "dana").await;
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
    let video = add_video(&mut tx, series, "Advent hope", "2026-12-20 10:00").await;
    let shoot = add_appointment(
        &mut tx,
        video,
        "Sermon",
        "2026-12-10 15:00Z",
        "2026-12-10 17:00Z",
    )
    .await
    .unwrap();
    // Gear: two FX3s, one with its serial recorded; one R5, packed for the shoot.
    let fx3 = add_model(&mut tx, "Sony FX3", "gear").await;
    let fx3_a = add_item(&mut tx, fx3).await.unwrap();
    let _fx3_b = add_item(&mut tx, fx3).await.unwrap();
    sqlx::query!(
        "UPDATE equipment_items SET serial_number = '5012345' WHERE pkid = $1",
        fx3_a
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let r5 = add_model(&mut tx, "Canon R5", "gear").await;
    let r5_item = add_item(&mut tx, r5).await.unwrap();
    let package = add_package(&mut tx, shoot, "Camera crate").await.unwrap();
    pack(&mut tx, package, r5_item).await.unwrap();
    grant_on_calendar(&mut tx, dana_id, calendar, &["found_files", "assets"], true).await;
    tx.commit().await.unwrap();
    let number = sqlx::query_scalar!(
        "SELECT slate_number FROM appointments WHERE pkid = $1",
        shoot
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let label = LabelPayload {
        client: "Main brand".into(),
        project: "Advent hope".into(),
        location: String::new(),
        id: number as u64,
        name: "Sermon".into(),
        timestamp_utc: "2026-12-10T15:02:00Z".into(),
        extra: Default::default(),
    };

    // A Sony card: the clip's camera is in the XML beside it.
    let card = "main-brand/inbox/A001/XDROOT/Clip";
    put(&root, &format!("{card}/C0001.MXF"), b"not really MXF");
    put(&root, &format!("{card}/C0001M01.XML"), SONY_XML.as_bytes());
    // A photo of the slate from the R5: only its model in EXIF, no serial.
    put(
        &root,
        "main-brand/inbox/stills/IMG_0001.jpg",
        &slate_photo(&label, "Canon", "Canon EOS R5"),
    );

    let page = submit(&mut dana, "/found-files", "/found-files/scan", &[]).await;
    assert!(page.location.is_some(), "{}", page.body);
    slates::read_pending(&pool, &meta()).await.unwrap();
    cameras::read_pending(&pool, &meta()).await.unwrap();

    let clip = format!("{card}/C0001.MXF");
    let read = sqlx::query!(
        "SELECT c.make, c.model, c.serial_number FROM found_file_cameras c
           JOIN found_files f ON f.pkid = c.found_file_id WHERE f.path = $1",
        clip
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(read.make.as_deref(), Some("Sony"));
    assert_eq!(read.model.as_deref(), Some("ILME-FX3"));
    assert_eq!(read.serial_number.as_deref(), Some("5012345"));
    // By serial: the FX3 with that serial, not the other one.
    assert_eq!(matched(&pool, &clip).await, Some(fx3_a));
    // By model: the one R5 packed for the photo's shoot (its own slate).
    let photo = "main-brand/inbox/stills/IMG_0001.jpg";
    assert_eq!(matched(&pool, photo).await, Some(r5_item));

    let list = dana.get("/found-files").await;
    assert!(list.body.contains("Sony FX3 #"), "{}", list.body);
    let clip_id = found_id(&pool, &clip).await;
    let page = dana.get(&format!("/found-files/{clip_id}")).await;
    assert!(
        page.body.contains("Sony ILME-FX3, serial 5012345"),
        "{}",
        page.body
    );
    assert!(page.body.contains("its serial number"), "{}", page.body);

    // Added as an asset, it keeps its camera.
    let kind = sqlx::query_scalar!("SELECT pkid FROM asset_kinds WHERE code = 'a_roll'")
        .fetch_one(&pool)
        .await
        .unwrap();
    let page = submit(
        &mut dana,
        &format!("/found-files/{clip_id}"),
        &format!("/found-files/{clip_id}/add"),
        &[("name", "Sermon A-cam"), ("kind_id", &kind.to_string())],
    )
    .await;
    let asset: Uuid = page
        .location
        .as_deref()
        .and_then(|l| l.strip_prefix("/assets/"))
        .and_then(|id| id.parse().ok())
        .unwrap_or_else(|| panic!("{}", page.body));
    let camera = sqlx::query_scalar!("SELECT camera_id FROM assets WHERE pkid = $1", asset)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(camera, Some(fx3_a));
    // And the asset's form offers the camera to change.
    let page = dana.get(&format!("/assets/{asset}")).await;
    assert!(page.body.contains("Camera or recorder"), "{}", page.body);
    std::fs::remove_dir_all(&root).unwrap();
}

/// Two pieces that fit equally match neither; a serial typed into the gear later matches then.
#[sqlx::test]
async fn an_unclear_match_names_no_camera(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let calendar = add_calendar(&mut tx, "Main brand").await;
    let channel = add_channel(&mut tx, calendar, "YouTube main", "0", None)
        .await
        .unwrap();
    let series = add_series(&mut tx, channel, "Sunday Service", "America/Toronto")
        .await
        .unwrap();
    let video = add_video(&mut tx, series, "Advent hope", "2026-12-20 10:00").await;
    let shoot = add_appointment(
        &mut tx,
        video,
        "Sermon",
        "2026-12-10 15:00Z",
        "2026-12-10 17:00Z",
    )
    .await
    .unwrap();
    let f6 = add_model(&mut tx, "Zoom F6", "gear").await;
    let one = add_item(&mut tx, f6).await.unwrap();
    let two = add_item(&mut tx, f6).await.unwrap();
    let package = add_package(&mut tx, shoot, "Sound").await.unwrap();
    pack(&mut tx, package, one).await.unwrap();
    pack(&mut tx, package, two).await.unwrap();
    let path = "main-brand/inbox/sound/ZOOM0001.WAV";
    let found = sqlx::query_scalar!(
        "INSERT INTO found_files (calendar_id, path, size_bytes, modified_at)
         VALUES ($1, $2, 1, now()) RETURNING pkid",
        calendar,
        path
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    sqlx::query!(
        r#"INSERT INTO found_file_slates (found_file_id, from_qr, label, appointment_id)
           VALUES ($1, FALSE, '{"id": 1}', $2)"#,
        found,
        shoot
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    cameras::save_read(
        &mut tx,
        found,
        &cameras::Device {
            make: None,
            model: Some("ZOOM F6".into()),
            serial_number: Some("F6-0042".into()),
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(matched(&pool, path).await, None);

    let mut tx = audit_tx(&pool).await;
    sqlx::query!(
        "UPDATE equipment_items SET serial_number = 'f6-0042' WHERE pkid = $1",
        two
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(matched(&pool, path).await, Some(two));
}
