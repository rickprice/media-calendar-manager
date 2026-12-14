//! Scanned paperwork: a release form printed from a person's or a place's page carries a
//! paperwork label; scanned into `_company/paperwork/inbox/`, the server reads the label (last
//! page first) and files the scan as their signed release. A paperwork folder's cover sheet
//! moves its scan into the folder. Anything else stays in the inbox, with the reason shown.

mod common;

use std::{fmt::Write as _, path::Path, process::Command};

use axum::{
    body::Body,
    http::{header, Request, StatusCode},
};
use chrono::{DateTime, Utc};
use common::*;
use field_label::LabelPayload;
use media_calendar_manager::{
    folders::{self, Owner},
    found_files,
    paperwork::{self, Kind, Label},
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

/// A PDF of letter-size pages with the given content streams.
fn pdf(contents: &[String]) -> Vec<u8> {
    let n = contents.len();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        format!(
            "<< /Type /Pages /Count {n} /Kids [{}] >>",
            (0..n)
                .map(|i| format!("{} 0 R", 3 + 2 * i))
                .collect::<Vec<_>>()
                .join(" ")
        ),
    ];
    for (i, content) in contents.iter().enumerate() {
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {} 0 R >>",
            4 + 2 * i
        ));
        objects.push(format!(
            "<< /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        ));
    }
    let mut out = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        writeln!(out, "{} 0 obj\n{object}\nendobj", i + 1).unwrap();
    }
    let xref = out.len();
    writeln!(out, "xref\n0 {}\n0000000000 65535 f ", objects.len() + 1).unwrap();
    for offset in offsets {
        writeln!(out, "{offset:010} 00000 n ").unwrap();
    }
    write!(
        out,
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        objects.len() + 1
    )
    .unwrap();
    out.into_bytes()
}

/// A page carrying the label's QR code, 2 inches across, the way the printed form has it.
fn label_page(label: &LabelPayload) -> String {
    let code =
        qrcode::QrCode::with_error_correction_level(label.to_json(), qrcode::EcLevel::H).unwrap();
    let width = code.width();
    let module = 144.0 / width as f64;
    let mut page = String::from("0 g\n");
    for (i, color) in code.to_colors().iter().enumerate() {
        if *color == qrcode::Color::Dark {
            let (x, y) = (i % width, i / width);
            writeln!(
                page,
                "{:.3} {:.3} {module:.3} {module:.3} re",
                400.0 + x as f64 * module,
                200.0 - (y + 1) as f64 * module
            )
            .unwrap();
        }
    }
    page.push_str("f\n");
    page
}

/// A signed form: two pages of text and the label at the end.
fn signed_form(label: &LabelPayload) -> Vec<u8> {
    let text = "BT /F1 12 Tf 72 700 Td (I agree) Tj ET".to_string();
    pdf(&[text.clone(), text, label_page(label)])
}

/// Puts a scan in the inbox, made at `when` (older than a minute, so it is read).
fn scan_in(root: &Path, name: &str, bytes: &[u8], when: &str) -> String {
    let inbox = root.join(paperwork::INBOX);
    std::fs::create_dir_all(&inbox).unwrap();
    let file = inbox.join(name);
    std::fs::write(&file, bytes).unwrap();
    let done = Command::new("touch")
        .args(["-d", when])
        .arg(&file)
        .status()
        .unwrap();
    assert!(done.success());
    format!("{}/{name}", paperwork::INBOX)
}

/// The printed label for paperwork label `number`, as its page shows it.
async fn printed(pool: &PgPool, number: i64, name: &str, location: &str) -> LabelPayload {
    let made = sqlx::query!(
        "SELECT kind, made_at FROM paperwork_labels WHERE number = $1",
        number
    )
    .fetch_one(pool)
    .await
    .unwrap();
    Label {
        number,
        kind: Kind::parse(&made.kind).unwrap(),
        name: name.into(),
        location: location.into(),
        printed_at: DateTime::<Utc>::from_timestamp(made.made_at.timestamp(), 0).unwrap(),
    }
    .payload()
}

fn number_in(location: Option<&str>) -> i64 {
    location
        .and_then(|l| l.strip_prefix("/paperwork/"))
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("not a paperwork page: {location:?}"))
}

async fn scan_outcome(pool: &PgPool, path: &str) -> (Option<String>, Option<String>) {
    sqlx::query!(
        "SELECT filed_path, problem FROM paperwork_scans WHERE path = $1 ORDER BY read_at DESC LIMIT 1",
        path
    )
    .fetch_one(pool)
    .await
    .map(|r| (r.filed_path, r.problem))
    .unwrap()
}

#[sqlx::test]
async fn signed_forms_and_cover_sheets_file_themselves(pool: PgPool) {
    let root = std::env::temp_dir().join(format!("mcm-paperwork-{}", Uuid::new_v4()));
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
    let (_, mut sam) = plain_browser(&pool, "sam").await;
    let mut tx = audit_tx(&pool).await;
    let jane = add_talent(&mut tx, "Jane Doe").await;
    let cafe: Uuid = sqlx::query_scalar!(
        "INSERT INTO locations (name) VALUES ('Cafe on King St') RETURNING pkid"
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    grant_company_wide(&mut tx, dana_id, &["talent", "locations"]).await;
    tx.commit().await.unwrap();

    // ===== Printing a talent release form =====
    let person = format!("/talent/{jane}");
    let page = dana.get(&person).await;
    assert!(
        page.body.contains(&format!("{person}/release-form")),
        "{}",
        page.body
    );
    let bad = submit(
        &mut dana,
        &person,
        &format!("{person}/release-form"),
        &[("covers", "All media"), ("valid_for_months", "0")],
    )
    .await;
    assert!(bad.body.contains("number of months"), "{}", bad.body);
    let page = submit(
        &mut dana,
        &person,
        &format!("{person}/release-form"),
        &[
            ("covers", "All media, **worldwide**, in perpetuity."),
            ("valid_for_months", "24"),
        ],
    )
    .await;
    let talent_form = number_in(page.location.as_deref());
    let page = dana.get(&format!("/paperwork/{talent_form}")).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("Appearance release"), "{}", page.body);
    assert!(page.body.contains("Jane Doe"));
    assert!(page.body.contains("<strong>worldwide</strong>"));
    assert!(page.body.contains("for 2 years from the day it is signed"));
    assert!(page.body.contains("Province of Ontario"));
    let svg = dana
        .get(&format!("/paperwork/{talent_form}/label.svg"))
        .await;
    assert_eq!(svg.content_type.as_deref(), Some("image/svg+xml"));
    // Someone who can't see talent sees no form, and can't make one.
    assert_eq!(
        sam.get(&format!("/paperwork/{talent_form}")).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(sam.get("/paperwork").await.status, StatusCode::FORBIDDEN);
    let refused = submit(
        &mut sam,
        "/dashboard",
        &format!("{person}/release-form"),
        &[("covers", "x")],
    )
    .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);

    // ===== And a location release form =====
    let place = format!("/locations/{cafe}");
    let page = submit(
        &mut dana,
        &place,
        &format!("{place}/release-form"),
        &[
            ("holder", "Mo Owner"),
            ("covers", "Inside the cafe, one day."),
        ],
    )
    .await;
    let location_form = number_in(page.location.as_deref());
    let page = dana.get(&format!("/paperwork/{location_form}")).await;
    assert!(page.body.contains("Mo Owner"), "{}", page.body);
    assert!(page.body.contains("Cafe on King St"));
    assert!(page.body.contains("in perpetuity (it does not expire)"));

    // ===== A folder label, kept by admins =====
    let page = submit(
        &mut admin,
        "/admin/paperwork-folders/new",
        "/admin/paperwork-folders",
        &[
            ("name", "Receipts"),
            ("folder_path", "/_company\\paperwork/receipts/"),
        ],
    )
    .await;
    let folder_page = page.location.clone().expect("made");
    let page = admin.get(&folder_page).await;
    let receipts: i64 = sqlx::query_scalar!(
        "SELECT number FROM paperwork_folders WHERE folder_path = '_company/paperwork/receipts'"
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(
        page.body.contains(&format!("/paperwork/{receipts}")),
        "{}",
        page.body
    );
    let inbox_folder = submit(
        &mut admin,
        "/admin/paperwork-folders/new",
        "/admin/paperwork-folders",
        &[
            ("name", "Loop"),
            ("folder_path", "_company/paperwork/inbox/again"),
        ],
    )
    .await;
    assert!(
        inbox_folder.body.contains("Not the paperwork inbox"),
        "{}",
        inbox_folder.body
    );
    assert_eq!(
        dana.get(&format!("/paperwork/{receipts}")).await.status,
        StatusCode::FORBIDDEN
    );

    // ===== Scans arrive =====
    let talent_label = printed(&pool, talent_form, "Jane Doe", "").await;
    let location_label = printed(&pool, location_form, "Cafe on King St", "Cafe on King St").await;
    let receipts_label = printed(&pool, receipts, "Receipts", "").await;
    let signed = scan_in(
        &root,
        "scan-001.pdf",
        &signed_form(&talent_label),
        "2026-12-04 10:00:00Z",
    );
    let location_scan = scan_in(
        &root,
        "scan-002.pdf",
        &signed_form(&location_label),
        "2026-12-04 11:00:00Z",
    );
    // A stack of receipts with the cover sheet scanned last.
    let receipts_scan = scan_in(
        &root,
        "receipts.pdf",
        &pdf(&[String::new(), String::new(), label_page(&receipts_label)]),
        "2026-12-04 12:00:00Z",
    );
    let unlabelled = scan_in(
        &root,
        "mystery.pdf",
        &pdf(&[String::new()]),
        "2026-12-04 12:00:00Z",
    );
    let mut slate = receipts_label.clone();
    slate.extra.clear();
    let slate_scan = scan_in(
        &root,
        "slate.pdf",
        &pdf(&[label_page(&slate)]),
        "2026-12-04 12:00:00Z",
    );
    // Still being written: it waits for the next look.
    let fresh = scan_in(
        &root,
        "fresh.pdf",
        &signed_form(&talent_label),
        &Utc::now().to_rfc3339(),
    );

    let read = paperwork::file_inbox(&pool, &meta())
        .await
        .unwrap()
        .unwrap();
    // Three filed, two left; the fresh one waits.
    assert_eq!(
        read,
        paperwork::Inbox {
            filed: 3,
            left: 2,
            waiting: 1
        }
    );

    // The talent release is filed with the person, dated when it was scanned.
    let release = sqlx::query!(
        r#"SELECT talent_id, covers, file_path, signed_at, expires_at, form_number
             FROM talent_releases WHERE form_number = $1"#,
        talent_form
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(release.talent_id, jane);
    assert_eq!(release.covers, "All media, **worldwide**, in perpetuity.");
    let expected = "_company/paperwork/talent/jane-doe/2026-12-04_release.pdf";
    assert_eq!(release.file_path.as_deref(), Some(expected));
    assert_eq!(release.signed_at.to_rfc3339(), "2026-12-04T10:00:00+00:00");
    assert_eq!(
        release.expires_at.map(|t| t.to_rfc3339()).as_deref(),
        Some("2028-12-04T10:00:00+00:00")
    );
    assert!(root.join(expected).is_file());
    assert!(!root.join(&signed).exists());
    assert_eq!(
        scan_outcome(&pool, &signed).await,
        (Some(expected.into()), None)
    );
    let folder: Option<String> =
        sqlx::query_scalar!("SELECT folder_path FROM talent WHERE pkid = $1", jane)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        folder.as_deref(),
        Some("_company/paperwork/talent/jane-doe")
    );

    // The location release, with who granted it and no expiry.
    let place_release = sqlx::query!(
        "SELECT location_id, holder, file_path, expires_at FROM location_releases
          WHERE form_number = $1",
        location_form
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(place_release.location_id, cafe);
    assert_eq!(place_release.holder, "Mo Owner");
    assert_eq!(place_release.expires_at, None);
    let place_file = place_release.file_path.unwrap();
    assert!(
        place_file.starts_with("_company/paperwork/locations/cafe-on-king-st/2026-12-04_release"),
        "{place_file}"
    );
    assert!(!root.join(&location_scan).exists());

    // The receipts move into their folder under a standard name: the day and the label.
    assert_eq!(
        scan_outcome(&pool, &receipts_scan).await,
        (
            Some("_company/paperwork/receipts/2026-12-04_receipts.pdf".into()),
            None
        )
    );
    assert!(root
        .join("_company/paperwork/receipts/2026-12-04_receipts.pdf")
        .is_file());

    // What can't be filed stays in the inbox, and says why.
    let (to, why) = scan_outcome(&pool, &unlabelled).await;
    assert_eq!(to, None);
    assert!(why.unwrap().contains("No label found"));
    assert!(root.join(&unlabelled).is_file());
    let (to, why) = scan_outcome(&pool, &slate_scan).await;
    assert_eq!(to, None);
    assert!(why.unwrap().contains("isn't a paperwork label"));
    assert!(root.join(&fresh).is_file());

    // A second scan of the signed form is caught, and nothing is read twice.
    let again = scan_in(
        &root,
        "scan-003.pdf",
        &signed_form(&talent_label),
        "2026-12-04 13:00:00Z",
    );
    // One look does both: the Found files button reads the inbox too, and says what it did.
    let page = submit(&mut admin, "/found-files", "/found-files/scan", &[]).await;
    let page = admin.get(page.location.as_deref().unwrap()).await;
    assert!(
        page.body
            .contains("Scanned paperwork: 0 filed, 1 left in the inbox, and 1 still arriving"),
        "{}",
        page.body
    );
    assert!(
        page.body.contains("So far:</strong> 0 files found"),
        "{}",
        page.body
    );
    let (to, why) = scan_outcome(&pool, &again).await;
    assert_eq!(to, None);
    assert!(why.unwrap().contains("already filed"));
    let releases: i64 = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM talent_releases WHERE talent_id = $1"#,
        jane
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(releases, 1);

    // The page lists what happened, for people who may see talent.
    let page = dana.get("/paperwork").await;
    assert_eq!(page.status, StatusCode::OK);
    // Counted from everything read so far, so a second look shows the total going up.
    assert!(
        page.body.contains("6 scans read, 3 filed, 3 not filed"),
        "{}",
        page.body
    );
    assert!(
        page.body.contains(&format!("Filed as {expected}")),
        "{}",
        page.body
    );
    assert!(page.body.contains("already filed"));
    // And the person's page shows the filed release.
    let page = dana.get(&person).await;
    assert!(page.body.contains("/talent-releases/"));

    std::fs::remove_dir_all(&root).unwrap();
}

const BOUNDARY: &str = "----mcm-test-boundary";

/// Posts the Found files upload form the way a browser does: token, calendar, then the file.
async fn upload(browser: &mut Browser, calendar: Uuid, name: &str, bytes: &[u8]) -> Page {
    let csrf = browser.get(found_files::PATH).await.csrf_token();
    let mut body = Vec::new();
    for (field, value) in [("csrf_token", csrf), ("calendar_id", calendar.to_string())] {
        body.extend_from_slice(
            format!(
                "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{field}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    body.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\n\
             Content-Type: application/pdf\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    browser
        .send(
            Request::builder()
                .method("POST")
                .uri(format!("{}/upload", found_files::PATH))
                .header(
                    header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={BOUNDARY}"),
                )
                .body(Body::from(body))
                .unwrap(),
        )
        .await
}

#[sqlx::test]
async fn signed_releases_found_anywhere_are_offered_for_filing(pool: PgPool) {
    let root = std::env::temp_dir().join(format!("mcm-found-paperwork-{}", Uuid::new_v4()));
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
    let (vic_id, mut vic) = plain_browser(&pool, "vic").await;
    let mut tx = audit_tx(&pool).await;
    let calendar = add_calendar(&mut tx, "Main brand").await;
    folders::suggest(&mut tx, Owner::Calendar, calendar)
        .await
        .unwrap();
    let jane = add_talent(&mut tx, "Jane Doe").await;
    let cafe: Uuid = sqlx::query_scalar!(
        "INSERT INTO locations (name) VALUES ('Cafe on King St') RETURNING pkid"
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    // Dana may file releases; Vic only works the Found files list.
    grant_company_wide(&mut tx, dana_id, &["talent", "locations"]).await;
    grant_on_calendar(&mut tx, dana_id, calendar, &["found_files"], true).await;
    grant_on_calendar(&mut tx, vic_id, calendar, &["found_files"], true).await;
    tx.commit().await.unwrap();
    let calendar_folder: String = sqlx::query_scalar!(
        "SELECT folder_path FROM calendars WHERE pkid = $1",
        calendar
    )
    .fetch_one(&pool)
    .await
    .unwrap()
    .unwrap();

    // Admin > Settings lists where things are, the inboxes first.
    let page = admin.get("/admin/settings").await;
    assert!(page.body.contains("Where things are"), "{}", page.body);
    assert!(page
        .body
        .contains(&format!("{root_text}/_company/paperwork/inbox")));
    assert!(page
        .body
        .contains(&format!("{root_text}/{calendar_folder}/inbox")));

    let person = format!("/talent/{jane}");
    let page = submit(
        &mut dana,
        &person,
        &format!("{person}/release-form"),
        &[("covers", "All media."), ("valid_for_months", "12")],
    )
    .await;
    let talent_form = number_in(page.location.as_deref());
    let place = format!("/locations/{cafe}");
    let page = submit(
        &mut dana,
        &place,
        &format!("{place}/release-form"),
        &[("holder", "Mo Owner"), ("covers", "One day.")],
    )
    .await;
    let location_form = number_in(page.location.as_deref());
    let talent_label = printed(&pool, talent_form, "Jane Doe", "").await;
    let location_label = printed(&pool, location_form, "Cafe on King St", "Cafe on King St").await;

    // A signed form scanned into a folder somewhere in the calendar, not the paperwork inbox.
    let stray = format!("{calendar_folder}/Inbox/scan 7.pdf");
    std::fs::create_dir_all(root.join(&calendar_folder).join("Inbox")).unwrap();
    std::fs::write(root.join(&stray), signed_form(&talent_label)).unwrap();
    assert!(Command::new("touch")
        .args(["-d", "2026-12-05 09:30:00Z"])
        .arg(root.join(&stray))
        .status()
        .unwrap()
        .success());
    // And one uploaded from the Found files page, into the calendar's inbox.
    let page = upload(
        &mut dana,
        calendar,
        "cafe.pdf",
        &signed_form(&location_label),
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let uploaded = format!("{calendar_folder}/inbox/cafe.pdf");
    assert!(root.join(&uploaded).is_file());

    found_files::scan(&pool, &meta()).await.unwrap();
    slates::read_pending(&pool, &meta()).await.unwrap();
    let list = dana.get(found_files::PATH).await;
    assert!(
        list.body
            .contains(&format!("Signed talent release, form {talent_form}")),
        "{}",
        list.body
    );
    assert!(list
        .body
        .contains(&format!("Signed location release, form {location_form}")));

    let stray_id: Uuid = sqlx::query_scalar!("SELECT pkid FROM found_files WHERE path = $1", stray)
        .fetch_one(&pool)
        .await
        .unwrap();
    let find = format!("{}/{stray_id}", found_files::PATH);
    let page = dana.get(&find).await;
    assert!(
        page.body.contains(&format!(
            "Signed talent release form {talent_form} for Jane Doe"
        )),
        "{}",
        page.body
    );
    assert!(page.body.contains("file-paperwork"));
    // Vic may act on finds but not make releases: no button, and the post is refused.
    let page = vic.get(&find).await;
    assert!(!page.body.contains("file-paperwork"), "{}", page.body);
    let refused = submit(&mut vic, &find, &format!("{find}/file-paperwork"), &[]).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);

    // Filed: moved to the person's folder with the standard name, and their release.
    let page = submit(&mut dana, &find, &format!("{find}/file-paperwork"), &[]).await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let expected = "_company/paperwork/talent/jane-doe/2026-12-05_release.pdf";
    assert!(root.join(expected).is_file());
    assert!(!root.join(&stray).exists());
    let release = sqlx::query!(
        "SELECT talent_id, file_path, signed_at FROM talent_releases WHERE form_number = $1",
        talent_form
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(release.talent_id, jane);
    assert_eq!(release.file_path.as_deref(), Some(expected));
    assert_eq!(release.signed_at.to_rfc3339(), "2026-12-05T09:30:00+00:00");
    let page = dana.get(&find).await;
    assert!(
        page.body.contains(&format!("it is now {expected}")),
        "{}",
        page.body
    );
    assert!(!page.body.contains("file-paperwork"));
    // It's off the list, and on the Scanned paperwork page.
    let list = dana.get(found_files::PATH).await;
    assert!(!list.body.contains(&format!("form {talent_form}")));
    let page = dana.get("/paperwork").await;
    assert!(
        page.body.contains(&format!("Filed as {expected}")),
        "{}",
        page.body
    );

    // The uploaded location release files the same way.
    let cafe_id: Uuid =
        sqlx::query_scalar!("SELECT pkid FROM found_files WHERE path = $1", uploaded)
            .fetch_one(&pool)
            .await
            .unwrap();
    let find = format!("{}/{cafe_id}", found_files::PATH);
    let page = submit(&mut dana, &find, &format!("{find}/file-paperwork"), &[]).await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let filed: Option<String> = sqlx::query_scalar!(
        "SELECT file_path FROM location_releases WHERE form_number = $1",
        location_form
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(
        filed.as_deref().is_some_and(|f| f
            .starts_with("_company/paperwork/locations/cafe-on-king-st/")
            && f.ends_with("_release.pdf")),
        "{filed:?}"
    );

    std::fs::remove_dir_all(&root).unwrap();
}
