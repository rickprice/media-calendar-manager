//! Printable release forms: the wording is a Markdown template (built in, or the company's own
//! file on the NAS), filled in from the page it is printed from: a person, a place or a shoot.
//! A printed form keeps its text, so changing the wording never changes a form already printed.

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

fn number_in(location: Option<&str>) -> i64 {
    location
        .and_then(|l| l.strip_prefix("/paperwork/"))
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("no form at {location:?}"))
}

#[sqlx::test]
async fn forms_fill_in_from_the_shoot_and_follow_the_company_wording(pool: PgPool) {
    let root = std::env::temp_dir().join(format!("mcm-release-forms-{}", Uuid::new_v4()));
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
    // The Producer, printed on every form.
    let saved = submit(
        &mut admin,
        "/admin/settings",
        "/admin/settings/company",
        &[
            ("company_name", "  Lion Media Inc. "),
            ("company_address", "1 King St W\r\n\r\nToronto ON M5H 1A1"),
        ],
    )
    .await;
    assert_eq!(saved.status, StatusCode::SEE_OTHER, "{}", saved.body);
    let settings = admin.get("/admin/settings").await;
    assert!(
        settings.body.contains("the built-in wording"),
        "{}",
        settings.body
    );
    assert!(settings
        .body
        .contains("_company/paperwork/forms/talent_release.md"));

    let (dana_id, mut dana) = plain_browser(&pool, "dana").await;
    let (sam_id, mut sam) = plain_browser(&pool, "sam").await;
    let mut tx = audit_tx(&pool).await;
    let calendar = add_calendar(&mut tx, "Main brand").await;
    let channel = add_channel(&mut tx, calendar, "Main", "2 days", None)
        .await
        .unwrap();
    let series = add_series(&mut tx, channel, "Kitchen", "America/Toronto")
        .await
        .unwrap();
    let video = add_video(&mut tx, series, "Bread basics", "2027-03-20 10:00").await;
    let shoot = add_appointment(
        &mut tx,
        video,
        "Bakery visit",
        "2027-03-15 14:00Z",
        "2027-03-15 18:00Z",
    )
    .await
    .unwrap();
    let jane = add_talent(&mut tx, "Jane Doe").await;
    book_talent(&mut tx, shoot, jane).await;
    let bakery: Uuid = sqlx::query_scalar!(
        "INSERT INTO locations (name, address) VALUES ('Corner Bakery', '9 Queen St E, Toronto')
         RETURNING pkid"
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    sqlx::query!(
        "UPDATE appointments SET location_id = $2 WHERE pkid = $1",
        shoot,
        bakery
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    grant_company_wide(&mut tx, dana_id, &["talent", "locations"]).await;
    grant_on_calendar(&mut tx, dana_id, calendar, &["appointments"], false).await;
    // Sam may make talent forms but can't see this shoot.
    grant_company_wide(&mut tx, sam_id, &["talent"]).await;
    tx.commit().await.unwrap();

    // ===== The shoot's page offers forms filled in from it =====
    let shoot_page = format!("/appointments/{shoot}");
    let page = dana.get(&shoot_page).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(
        page.body.contains(&format!("/talent/{jane}/release-form")),
        "{}",
        page.body
    );
    assert!(page
        .body
        .contains(&format!("/locations/{bakery}/release-form")));
    assert!(page.body.contains("Bakery visit"));
    assert!(page.body.contains("/release-forms/talent"));

    let page = submit(
        &mut dana,
        &shoot_page,
        &format!("/talent/{jane}/release-form"),
        &[
            ("covers", "Recordings made during the bakery shoot."),
            ("valid_for_months", "12"),
            ("appointment_id", &shoot.to_string()),
        ],
    )
    .await;
    let form = number_in(page.location.as_deref());
    let page = dana.get(&format!("/paperwork/{form}")).await;
    assert_eq!(page.status, StatusCode::OK);
    for expected in [
        "Appearance release",
        "Jane Doe",
        "Lion Media Inc",
        "1 King St W, Toronto ON M5H 1A1",
        "for one year from the day it is signed",
        "Recordings made during the bakery shoot.",
        "Province of Ontario",
        "/label.svg",
    ] {
        assert!(page.body.contains(expected), "{expected}: {}", page.body);
    }
    let kept: Option<String> = sqlx::query_scalar!(
        "SELECT printed_text FROM talent_release_forms WHERE number = $1",
        form
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(kept.unwrap().contains("Jane Doe"));

    // Someone who can't see the shoot can't print from it.
    let refused = submit(
        &mut sam,
        "/dashboard",
        &format!("/talent/{jane}/release-form"),
        &[("covers", "x"), ("appointment_id", &shoot.to_string())],
    )
    .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);

    // ===== A company's own wording, with the shoot's fields =====
    let forms = root.join("_company/paperwork/forms");
    std::fs::create_dir_all(&forms).unwrap();
    std::fs::write(
        forms.join("location_release.md"),
        "# Our location agreement\n\n{{ holder }} lets {{ company }} film at {{ location }} \
         ({{ location_address }}) for {{ shoot }} on {{ shoot_date }}, video {{ video }}.\n\n\
         {{ covers }}\n\n{{ witness }}\n",
    )
    .unwrap();
    let settings = admin.get("/admin/settings").await;
    assert!(
        settings.body.contains(
            "the company&#39;s own wording, _company/paperwork/forms/location_release.md"
        ) || settings.body.contains(
            "the company&#x27;s own wording, _company/paperwork/forms/location_release.md"
        ),
        "{}",
        settings.body
    );
    assert!(settings.body.contains("witness"), "{}", settings.body);

    let page = dana.get(&shoot_page).await;
    let page_csrf = page.csrf_token();
    let page = dana
        .post(
            &format!("/locations/{bakery}/release-form"),
            &[
                ("csrf_token", &page_csrf),
                ("holder", "Mo Baker"),
                ("covers", "Filming in the shop."),
                ("appointment_id", &shoot.to_string()),
            ],
        )
        .await;
    let place_form = number_in(page.location.as_deref());
    let page = dana.get(&format!("/paperwork/{place_form}")).await;
    for expected in [
        "Our location agreement",
        "Mo Baker lets Lion Media Inc",
        "Corner Bakery",
        "9 Queen St E, Toronto",
        "Bakery visit on March 15, 2027, video Bread basics",
        "Filming in the shop.",
        "{{ witness }}",
    ] {
        assert!(page.body.contains(expected), "{expected}: {}", page.body);
    }
    // The place's page now starts the next form with who signed... once a release is filed;
    // a form alone names no one yet.
    let page = dana.get(&format!("/locations/{bakery}")).await;
    assert!(page.body.contains("/release-forms/location"));

    // Changing the wording leaves forms already printed as they were.
    std::fs::write(
        forms.join("location_release.md"),
        "# Changed\n\n{{ holder }}\n",
    )
    .unwrap();
    let page = dana.get(&format!("/paperwork/{place_form}")).await;
    assert!(page.body.contains("Our location agreement"));

    // A wording file that can't be read stops printing rather than using other wording.
    std::fs::write(forms.join("location_release.md"), "   \n").unwrap();
    let page = submit(
        &mut dana,
        &format!("/locations/{bakery}"),
        &format!("/locations/{bakery}/release-form"),
        &[("holder", "Mo Baker"), ("covers", "Again.")],
    )
    .await;
    assert!(page.body.contains("is empty"), "{}", page.body);

    // ===== Blank forms =====
    let page = dana.get("/release-forms/talent").await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("Appearance release"));
    assert!(page.body.contains("Lion Media Inc"));
    assert!(!page.body.contains("/label.svg"));
    let wording = dana.get("/release-forms/talent/wording.md").await;
    assert!(wording.body.contains("{{ name }}"));
    assert_eq!(
        sam.get("/release-forms/location").await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        dana.get("/release-forms/nothing").await.status,
        StatusCode::NOT_FOUND
    );

    std::fs::remove_dir_all(&root).ok();
}
