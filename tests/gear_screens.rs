//! Stage 7's screens through the router: Equipment and Kits are company-wide, pieces nest by
//! asset tag with refusals in words, a calendar team books a kit for a shoot, ticks it packed,
//! scans it out and back in (filing damage), and can't touch another calendar's packages, and
//! rented pieces come in on a rental need and go back with it.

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

fn id_from(location: &str) -> Uuid {
    let tail = location.rsplit('/').next().unwrap();
    Uuid::parse_str(tail.split('?').next().unwrap()).unwrap()
}

async fn kind(pool: &PgPool, code: &str) -> String {
    sqlx::query_scalar!(
        r#"SELECT pkid::text AS "pkid!" FROM equipment_kinds WHERE code = $1"#,
        code
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

/// A calendar with a video and a shoot far ahead; returns (calendar, appointment).
async fn shoot(pool: &PgPool, name: &str) -> (Uuid, Uuid) {
    let mut tx = audit_tx(pool).await;
    let calendar = add_calendar(&mut tx, name).await;
    let channel = add_channel(
        &mut tx,
        calendar,
        &format!("{name} YouTube"),
        "UTC",
        "0",
        None,
    )
    .await
    .unwrap();
    let series = add_series(&mut tx, channel, "Weekly").await.unwrap();
    let video = add_video(&mut tx, series, "Episode", "2099-06-10 10:00").await;
    let appointment = add_appointment(
        &mut tx,
        video,
        &format!("{name} shoot"),
        "2099-05-03 09:00Z",
        "2099-05-03 17:00Z",
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    (calendar, appointment)
}

#[sqlx::test]
async fn equipment_is_company_wide_and_pieces_nest_by_asset_tag(pool: PgPool) {
    let (main, _) = shoot(&pool, "Main").await;
    let (user, mut browser) = plain_browser(&pool, "gwen").await;
    let mut tx = audit_tx(&pool).await;
    grant_on_calendar(
        &mut tx,
        user,
        main,
        &["equipment", "kits", "packages"],
        true,
    )
    .await;
    tx.commit().await.unwrap();

    // A calendar grant doesn't open a company-wide screen.
    assert_eq!(
        browser.get("/equipment").await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(browser.get("/kits").await.status, StatusCode::FORBIDDEN);

    let mut tx = audit_tx(&pool).await;
    grant_company_wide(&mut tx, user, &["equipment", "kits"]).await;
    tx.commit().await.unwrap();
    assert_eq!(browser.get("/equipment").await.status, StatusCode::OK);
    assert!(browser
        .get("/dashboard")
        .await
        .body
        .contains("/equipment-models"));

    let gear = kind(&pool, "gear").await;
    let page = submit(
        &mut browser,
        "/equipment-models/new",
        "/equipment-models",
        &[("name", "Sony FX3"), ("kind_id", &gear), ("notes", "")],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let camera_model = id_from(page.location.as_deref().unwrap()).to_string();
    let case = kind(&pool, "case").await;
    let page = submit(
        &mut browser,
        "/equipment-models/new",
        "/equipment-models",
        &[("name", "Camera bag"), ("kind_id", &case), ("notes", "")],
    )
    .await;
    let bag_model = id_from(page.location.as_deref().unwrap()).to_string();

    // A new piece gets its asset tag from the database and starts Ready.
    let page = submit(
        &mut browser,
        "/equipment/new",
        "/equipment",
        &[("model_id", &camera_model), ("nickname", "Camera B")],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let camera = id_from(page.location.as_deref().unwrap());
    let page = submit(
        &mut browser,
        "/equipment/new",
        "/equipment",
        &[("model_id", &bag_model)],
    )
    .await;
    let bag = id_from(page.location.as_deref().unwrap());
    let mut conn = pool.acquire().await.unwrap();
    let camera_tag = asset_tag(&mut conn, camera).await;
    let bag_tag = asset_tag(&mut conn, bag).await;
    let page = browser.get(&format!("/equipment/{camera}")).await;
    assert!(page
        .body
        .contains(&format!("Asset tag <strong>{camera_tag}</strong>")));
    assert!(page.body.contains("Stage: <strong>Ready</strong>"));

    // The camera goes in its bag by the bag's tag; the bag can't go in the camera.
    let uri = format!("/equipment/{camera}");
    let page = submit(
        &mut browser,
        &uri,
        &format!("{uri}/put-in"),
        &[("container_tag", &format!("#{bag_tag}"))],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let page = browser.get(&format!("/equipment/{bag}")).await;
    assert!(page.body.contains("Camera B"), "the bag holds the camera");
    let page = submit(
        &mut browser,
        &format!("/equipment/{bag}"),
        &format!("/equipment/{bag}/put-in"),
        &[("container_tag", &camera_tag.to_string())],
    )
    .await;
    assert!(page.body.contains("cases hold gear"), "{}", page.body);
    let page = submit(
        &mut browser,
        &uri,
        &format!("{uri}/put-in"),
        &[("container_tag", "999999")],
    )
    .await;
    assert!(page
        .body
        .contains("No piece in use has the asset tag 999999"));

    // Stepping it along the gear workflow.
    let damaged = sqlx::query_scalar!(
        r#"SELECT pkid::text AS "pkid!" FROM workflow_states WHERE code = 'damaged'"#
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let page = submit(
        &mut browser,
        &uri,
        &format!("{uri}/step"),
        &[("to_state_id", &damaged)],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    assert_eq!(gear_state(&mut conn, camera).await, "damaged");
}

#[sqlx::test]
async fn a_calendar_team_books_a_kit_and_scans_it_out_and_back_in(pool: PgPool) {
    let (main, appointment) = shoot(&pool, "Main").await;
    let (_, their_appointment) = shoot(&pool, "Other").await;
    let mut tx = audit_tx(&pool).await;
    let crate_model = add_model(&mut tx, "Pelican 1650", "crate").await;
    let camera_model = add_model(&mut tx, "Sony FX3", "gear").await;
    let aa = add_model(&mut tx, "AA battery", "consumable").await;
    let crate_a = add_item(&mut tx, crate_model).await.unwrap();
    let camera = add_item(&mut tx, camera_model).await.unwrap();
    put_inside(&mut tx, camera, crate_a).await.unwrap();
    let list = sqlx::query_scalar!(
        "INSERT INTO package_templates (name) VALUES ('Interview kit') RETURNING pkid"
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    for (model, quantity) in [(camera_model, 1), (aa, 4)] {
        sqlx::query!(
            "INSERT INTO package_template_items (package_template_id, model_id, quantity)
             VALUES ($1, $2, $3)",
            list,
            model,
            quantity
        )
        .execute(&mut *tx)
        .await
        .unwrap();
    }
    let kit = sqlx::query_scalar!(
        "INSERT INTO kits (name, container_id, package_template_id)
         VALUES ('Interview kit A', $1, $2) RETURNING pkid",
        crate_a,
        list
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let theirs = add_package(&mut tx, their_appointment, "Their crate")
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let (user, mut browser) = plain_browser(&pool, "pat").await;
    let mut tx = audit_tx(&pool).await;
    grant_on_calendar(
        &mut tx,
        user,
        main,
        &["videos", "appointments", "packages"],
        true,
    )
    .await;
    tx.commit().await.unwrap();

    // Book the kit: the crate and the camera in it are added, the list becomes the needs.
    let page = browser.get("/packages/new").await;
    assert!(page.body.contains(&kit.to_string()), "the kit is offered");
    assert!(!page.body.contains(&their_appointment.to_string()));
    let appointment_id = appointment.to_string();
    let kit_id = kit.to_string();
    let page = submit(
        &mut browser,
        "/packages/new",
        "/packages",
        &[
            ("appointment_id", &appointment_id),
            ("name", "Crate 1"),
            ("kit_id", &kit_id),
        ],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let package = id_from(page.location.as_deref().unwrap());
    let uri = format!("/packages/{package}");
    let page = browser.get(&uri).await;
    assert!(page.body.contains("booked from the kit Interview kit A"));
    assert!(page.body.contains("Sony FX3"));
    assert!(
        page.body.contains("<strong>0 (short)</strong>"),
        "no batteries yet"
    );
    assert!(browser
        .get(&format!("/appointments/{appointment}"))
        .await
        .body
        .contains(&format!("/packages/{package}")));

    // Another calendar's package stays shut, for reading and for writing.
    assert_eq!(
        browser.get(&format!("/packages/{theirs}")).await.status,
        StatusCode::FORBIDDEN
    );
    let csrf = browser.get(&uri).await.csrf_token();
    let mut conn = pool.acquire().await.unwrap();
    let camera_tag = asset_tag(&mut conn, camera).await.to_string();
    let crate_tag = asset_tag(&mut conn, crate_a).await.to_string();
    let page = browser
        .post(
            &format!("/packages/{theirs}/add-item"),
            &[("csrf_token", &csrf), ("asset_tag", &camera_tag)],
        )
        .await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);

    // Nothing leaves before it is ticked packed.
    let page = submit(
        &mut browser,
        &uri,
        &format!("{uri}/check-out"),
        &[("asset_tag", &crate_tag)],
    )
    .await;
    assert!(page.body.contains("ticked as packed yet"), "{}", page.body);
    let rows = sqlx::query_scalar!(
        "SELECT pkid FROM package_items WHERE package_id = $1 AND archived_at IS NULL",
        package
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 2);
    for row in rows {
        let row = row.to_string();
        let page = submit(
            &mut browser,
            &uri,
            &format!("{uri}/packed"),
            &[("row_id", &row)],
        )
        .await;
        assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    }
    // Scanning the crate out covers the camera inside it.
    let page = submit(
        &mut browser,
        &uri,
        &format!("{uri}/check-out"),
        &[("asset_tag", &crate_tag)],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    assert_eq!(gear_state(&mut conn, crate_a).await, "in_use");
    assert_eq!(gear_state(&mut conn, camera).await, "in_use");
    let page = browser.get("/packed-items").await;
    assert!(page.body.contains("Crate 1"));

    // The camera comes back damaged with a note; then everything else, all good.
    let page = submit(
        &mut browser,
        &uri,
        &format!("{uri}/check-in"),
        &[
            ("asset_tag", &camera_tag),
            ("outcome", "damaged"),
            ("issue", "lens mount loose"),
        ],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    assert_eq!(gear_state(&mut conn, camera).await, "damaged");
    assert_eq!(gear_state(&mut conn, crate_a).await, "in_use");
    let page = submit(
        &mut browser,
        &uri,
        &format!("{uri}/check-in"),
        &[("asset_tag", ""), ("outcome", "ready"), ("issue", "")],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    assert_eq!(gear_state(&mut conn, crate_a).await, "ready");
    let issue = sqlx::query_scalar!(
        "SELECT description FROM equipment_issues WHERE item_id = $1",
        camera
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(issue, "lens mount loose");

    // The damaged camera can't be packed again until it is fixed; the refusal is in words.
    let (_, later) = {
        let mut tx = audit_tx(&pool).await;
        let video = sqlx::query_scalar!(
            "SELECT video_id FROM appointments WHERE pkid = $1",
            appointment
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let later = add_appointment(
            &mut tx,
            video,
            "Pickups",
            "2099-05-10 09:00Z",
            "2099-05-10 12:00Z",
        )
        .await
        .unwrap();
        let package = add_package(&mut tx, later, "Crate 2").await.unwrap();
        tx.commit().await.unwrap();
        (later, package)
    };
    let later_uri = format!("/packages/{later}");
    let page = submit(
        &mut browser,
        &later_uri,
        &format!("{later_uri}/add-item"),
        &[("asset_tag", &camera_tag)],
    )
    .await;
    assert!(
        page.body
            .contains("is Damaged, and only Ready gear can be packed"),
        "{}",
        page.body
    );

    // Each scan is in the audit log under the person who made it.
    let scans = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM audit_events
            WHERE object_type = 'package_items' AND actor_user_id = $1 AND calendar_id = $2
              AND changes ? 'checked_out_at'"#,
        user,
        main
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(scans, 2);
}

#[sqlx::test]
async fn rented_pieces_come_in_on_a_rental_need_and_go_back_with_it(pool: PgPool) {
    let (main, appointment) = shoot(&pool, "Main").await;
    let mut tx = audit_tx(&pool).await;
    let model = add_model(&mut tx, "Aputure 600d", "gear").await;
    let rental = add_shoot_need(&mut tx, appointment, "Two more lights", "rental", "0", None)
        .await
        .unwrap();
    let lunch = add_shoot_need(&mut tx, appointment, "Lunch", "food", "4 hours", None)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let (user, mut browser) = plain_browser(&pool, "rae").await;
    let mut tx = audit_tx(&pool).await;
    grant_on_calendar(
        &mut tx,
        user,
        main,
        &["videos", "appointments", "shoot_needs"],
        true,
    )
    .await;
    tx.commit().await.unwrap();

    assert!(!browser
        .get(&format!("/shoot-needs/{lunch}"))
        .await
        .body
        .contains("Rented pieces"));
    let uri = format!("/shoot-needs/{rental}");
    let page = browser.get(&uri).await;
    assert!(page.body.contains("Rented pieces"));
    let model_id = model.to_string();
    for serial in ["RH-1", "RH-2"] {
        let page = submit(
            &mut browser,
            &uri,
            &format!("{uri}/rent"),
            &[("model_id", &model_id), ("serial_number", serial)],
        )
        .await;
        assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    }
    let page = browser.get(&uri).await;
    assert!(page.body.contains("serial RH-1") && page.body.contains("serial RH-2"));
    // A food need takes no rented pieces.
    let csrf = page.csrf_token();
    let page = browser
        .post(
            &format!("/shoot-needs/{lunch}/rent"),
            &[("csrf_token", &csrf), ("model_id", &model_id)],
        )
        .await;
    assert!(
        page.body
            .contains("Only a rental need can hold rented pieces"),
        "{}",
        page.body
    );

    // Booked, picked up, returned: the pieces go back and leave the gear list.
    for code in ["arranged", "in_use", "returned"] {
        let to = sqlx::query_scalar!(
            r#"SELECT pkid::text AS "pkid!" FROM workflow_states WHERE code = $1"#,
            code
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        let page = submit(
            &mut browser,
            &uri,
            &format!("{uri}/step"),
            &[("to_state_id", &to)],
        )
        .await;
        assert_eq!(page.status, StatusCode::SEE_OTHER, "{code}: {}", page.body);
    }
    let live = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM rental_items r JOIN equipment_items i ON i.pkid = r.item_id
            WHERE r.need_id = $1 AND (r.archived_at IS NULL OR i.archived_at IS NULL)"#,
        rental
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(live, 0);
}

#[sqlx::test]
async fn every_gear_page_draws_and_a_kit_with_broken_gear_is_refused_in_words(pool: PgPool) {
    let (_, appointment) = shoot(&pool, "Main").await;
    let mut tx = audit_tx(&pool).await;
    let crate_model = add_model(&mut tx, "Pelican 1650", "crate").await;
    let camera_model = add_model(&mut tx, "Sony FX3", "gear").await;
    let aa = add_model(&mut tx, "AA battery", "consumable").await;
    let crate_a = add_item(&mut tx, crate_model).await.unwrap();
    let camera = add_item(&mut tx, camera_model).await.unwrap();
    put_inside(&mut tx, camera, crate_a).await.unwrap();
    set_gear_state(&mut tx, camera, "damaged").await.unwrap();
    let list = sqlx::query_scalar!(
        "INSERT INTO package_templates (name) VALUES ('Interview kit') RETURNING pkid"
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let line = sqlx::query_scalar!(
        "INSERT INTO package_template_items (package_template_id, model_id, quantity)
         VALUES ($1, $2, 2) RETURNING pkid",
        list,
        camera_model
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let kit = sqlx::query_scalar!(
        "INSERT INTO kits (name, container_id, package_template_id)
         VALUES ('Interview kit A', $1, $2) RETURNING pkid",
        crate_a,
        list
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let package = add_package(&mut tx, appointment, "Crate 9").await.unwrap();
    let supply = sqlx::query_scalar!(
        "INSERT INTO package_supplies (calendar_id, package_id, model_id, quantity)
         SELECT calendar_id, pkid, $2, 4 FROM packages WHERE pkid = $1 RETURNING pkid",
        package,
        aa
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let issue = sqlx::query_scalar!(
        "INSERT INTO equipment_issues (item_id, description) VALUES ($1, 'cracked') RETURNING pkid",
        camera
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let (_, mut browser) = admin_browser(&pool, "ada").await;

    for list in [
        "/equipment",
        "/equipment-models",
        "/storage-locations",
        "/equipment-issues",
        "/kits",
        "/kit-lists",
        "/kit-list-items",
        "/packages",
        "/package-needs",
        "/packed-items",
        "/package-supplies",
    ] {
        assert_eq!(browser.get(list).await.status, StatusCode::OK, "{list}");
        if list != "/packed-items" {
            let new = format!("{list}/new");
            assert_eq!(browser.get(&new).await.status, StatusCode::OK, "{new}");
        }
    }
    for page in [
        format!("/equipment/{camera}"),
        format!("/equipment/{crate_a}"),
        format!("/equipment-models/{camera_model}"),
        format!("/equipment-issues/{issue}"),
        format!("/kits/{kit}"),
        format!("/kit-lists/{list}"),
        format!("/kit-list-items/{line}"),
        format!("/packages/{package}"),
        format!("/packages/{package}/checklist"),
        format!("/package-supplies/{supply}"),
    ] {
        assert_eq!(browser.get(&page).await.status, StatusCode::OK, "{page}");
    }
    let page = browser.get(&format!("/kits/{kit}")).await;
    assert!(
        page.body.contains("<strong>1 (short)</strong>"),
        "{}",
        page.body
    );
    assert!(page.body.contains("Sony FX3 #"));

    // Booking the kit with its damaged camera inside is refused, and nothing is saved.
    let appointment_id = appointment.to_string();
    let kit_id = kit.to_string();
    let page = submit(
        &mut browser,
        "/packages/new",
        "/packages",
        &[
            ("appointment_id", &appointment_id),
            ("name", "Crate 1"),
            ("kit_id", &kit_id),
        ],
    )
    .await;
    assert!(
        page.body
            .contains("only gear in the Ready state can be packed"),
        "{}",
        page.body
    );
    let packages =
        sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM packages WHERE name = 'Crate 1'"#)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(packages, 0);
}
