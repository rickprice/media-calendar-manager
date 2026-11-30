//! Stage 7's database rules: consumables are never tagged, a holder always ranks below what it
//! holds, a piece is in one place and one package at a time, only Ready gear is packed, packed
//! before out and out before in, supplies are consumables, rented pieces only sit on a rental
//! need, where each piece is kept, and the gear rows on the problems report.

mod common;

use chrono::{Duration, Utc};
use common::*;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

/// A calendar with a channel, a series and a video released far ahead.
async fn video(conn: &mut PgConnection, name: &str) -> Uuid {
    let calendar = add_calendar(conn, name).await;
    let channel = add_channel(conn, calendar, &format!("{name} YouTube"), "0", None)
        .await
        .unwrap();
    let series = add_series(conn, channel, "Weekly", "UTC").await.unwrap();
    add_video(conn, series, "Episode", "2099-06-10 10:00").await
}

/// A UTC moment `hours` from now, as text for an appointment.
fn at(hours: i64) -> String {
    (Utc::now() + Duration::hours(hours)).to_rfc3339()
}

#[sqlx::test]
async fn every_new_table_is_audited_guarded_and_never_deleted(pool: PgPool) {
    let tables = [
        "equipment_kinds",
        "equipment_models",
        "storage_locations",
        "equipment_items",
        "equipment_contents",
        "equipment_issues",
        "package_templates",
        "package_template_items",
        "kits",
        "packages",
        "package_needs",
        "package_items",
        "package_supplies",
        "kit_bookings",
        "rental_items",
    ];
    for table in tables {
        let triggers: Vec<String> = sqlx::query_scalar!(
            r#"SELECT tgname AS "name!" FROM pg_trigger
                WHERE tgrelid = $1::text::regclass AND NOT tgisinternal ORDER BY 1"#,
            table
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        for wanted in ["audit", "no_delete", "no_truncate"] {
            assert!(
                triggers.iter().any(|t| t == wanted),
                "{table} lacks {wanted}: {triggers:?}"
            );
        }
    }
    let steps = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM pg_trigger
            WHERE tgrelid = 'equipment_items'::regclass AND tgname = 'workflow_step'"#
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(steps, 1, "equipment_items is not under workflow control");

    let mut tx = audit_tx(&pool).await;
    let model = add_model(&mut tx, "Sony FX3", "gear").await;
    let item = add_item(&mut tx, model).await.unwrap();
    let deleted = sqlx::query!("DELETE FROM equipment_items WHERE pkid = $1", item)
        .execute(&mut *tx)
        .await;
    assert!(deleted.is_err(), "a piece of gear was deleted");
}

#[sqlx::test]
async fn asset_tags_come_from_the_database_and_consumables_are_never_tagged(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let camera = add_model(&mut tx, "Sony FX3", "gear").await;
    let aa = add_model(&mut tx, "AA battery", "consumable").await;
    let a = add_item(&mut tx, camera).await.unwrap();
    let b = add_item(&mut tx, camera).await.unwrap();
    assert!(asset_tag(&mut tx, b).await > asset_tag(&mut tx, a).await);
    assert_eq!(gear_state(&mut tx, a).await, "ready");

    // A consumable is counted, never a tagged piece.
    let mut sp = sqlx::Connection::begin(&mut *tx).await.unwrap();
    assert!(refusal(add_item(&mut sp, aa).await).contains("equipment_items_tagged"));
    sp.rollback().await.unwrap();

    // A tagged model with pieces can't turn into a consumable: the copy carries on and the
    // piece's CHECK refuses it.
    let mut sp = sqlx::Connection::begin(&mut *tx).await.unwrap();
    let turned = sqlx::query!(
        "UPDATE equipment_models m SET kind_id = k.pkid, nest_rank = k.nest_rank,
                is_tagged = k.is_tagged
           FROM equipment_kinds k WHERE m.pkid = $1 AND k.code = 'consumable'",
        camera
    )
    .execute(&mut *sp)
    .await;
    assert!(refusal(turned).contains("equipment_items_tagged"));
    sp.rollback().await.unwrap();

    // Two live pieces of one model can't share a serial.
    sqlx::query!(
        "UPDATE equipment_items SET serial_number = 'S-1' WHERE pkid = $1",
        a
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let mut sp = sqlx::Connection::begin(&mut *tx).await.unwrap();
    let same = sqlx::query!(
        "UPDATE equipment_items SET serial_number = 's-1' WHERE pkid = $1",
        b
    )
    .execute(&mut *sp)
    .await;
    assert!(refusal(same).contains("equipment_items_serial_unique"));
    sp.rollback().await.unwrap();
}

#[sqlx::test]
async fn a_holder_ranks_below_what_it_holds_and_a_piece_is_in_one_place(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let crate_model = add_model(&mut tx, "Pelican 1650", "crate").await;
    let bag_model = add_model(&mut tx, "Camera bag", "case").await;
    let camera_model = add_model(&mut tx, "Sony FX3", "gear").await;
    let battery_model = add_model(&mut tx, "NP-FZ100", "accessory").await;
    let crate_a = add_item(&mut tx, crate_model).await.unwrap();
    let bag = add_item(&mut tx, bag_model).await.unwrap();
    let camera = add_item(&mut tx, camera_model).await.unwrap();
    let battery = add_item(&mut tx, battery_model).await.unwrap();
    put_inside(&mut tx, bag, crate_a).await.unwrap();
    put_inside(&mut tx, camera, bag).await.unwrap();
    put_inside(&mut tx, battery, camera).await.unwrap();

    // Nothing can hold something of its own rank or lower, so no loops however deep.
    let mut sp = sqlx::Connection::begin(&mut *tx).await.unwrap();
    assert!(refusal(put_inside(&mut sp, crate_a, battery).await)
        .contains("equipment_contents_holder_ranks_lower"));
    sp.rollback().await.unwrap();
    // One place at a time: the battery is on the camera already.
    let other_camera = add_item(&mut tx, camera_model).await.unwrap();
    let mut sp = sqlx::Connection::begin(&mut *tx).await.unwrap();
    assert!(refusal(put_inside(&mut sp, battery, other_camera).await)
        .contains("equipment_contents_one_place"));
    sp.rollback().await.unwrap();

    // A camera model turned into a crate would rank below its battery's holder: refused.
    let mut sp = sqlx::Connection::begin(&mut *tx).await.unwrap();
    let turned = sqlx::query!(
        "UPDATE equipment_models m SET kind_id = k.pkid, nest_rank = k.nest_rank,
                is_tagged = k.is_tagged
           FROM equipment_kinds k WHERE m.pkid = $1 AND k.code = 'crate'",
        camera_model
    )
    .execute(&mut *sp)
    .await;
    assert!(refusal(turned).contains("equipment_contents_holder_ranks_lower"));
    sp.rollback().await.unwrap();

    // Where each piece is kept: up the chain to the first with a storage location.
    let cage = sqlx::query_scalar!(
        "INSERT INTO storage_locations (name) VALUES ('Cage 2') RETURNING pkid"
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    sqlx::query!(
        "UPDATE equipment_items SET storage_location_id = $2, nickname = 'Crate A' WHERE pkid = $1",
        crate_a,
        cage
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query!(
        "UPDATE equipment_items SET nickname = 'Bag A' WHERE pkid = $1",
        bag
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let w = sqlx::query!(
        r#"SELECT holders AS "holders!", location AS "location!" FROM equipment_whereabouts
            WHERE item_id = $1"#,
        battery
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let camera_tag = asset_tag(&mut tx, camera).await;
    assert_eq!(
        w.holders,
        format!("Crate A > Bag A > Sony FX3 #{camera_tag}")
    );
    assert_eq!(w.location, "Cage 2");
}

#[sqlx::test]
async fn only_ready_gear_is_packed_once_at_a_time_and_scanned_in_order(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let video = video(&mut tx, "Main").await;
    let monday = add_appointment(
        &mut tx,
        video,
        "Monday",
        "2099-05-03 09:00Z",
        "2099-05-03 17:00Z",
    )
    .await
    .unwrap();
    let overlap = add_appointment(
        &mut tx,
        video,
        "Also Monday",
        "2099-05-03 15:00Z",
        "2099-05-03 19:00Z",
    )
    .await
    .unwrap();
    let tuesday = add_appointment(
        &mut tx,
        video,
        "Tuesday",
        "2099-05-04 09:00Z",
        "2099-05-04 17:00Z",
    )
    .await
    .unwrap();
    let model = add_model(&mut tx, "Sony FX3", "gear").await;
    let camera = add_item(&mut tx, model).await.unwrap();
    let crate1 = add_package(&mut tx, monday, "Crate 1").await.unwrap();
    let row = pack(&mut tx, crate1, camera).await.unwrap();

    // Not in two packages at overlapping times; another day is fine.
    let other = add_package(&mut tx, overlap, "Crate 2").await.unwrap();
    let mut sp = sqlx::Connection::begin(&mut *tx).await.unwrap();
    assert!(refusal(pack(&mut sp, other, camera).await).contains("package_items_no_double_booking"));
    sp.rollback().await.unwrap();
    let later = add_package(&mut tx, tuesday, "Crate 3").await.unwrap();
    pack(&mut tx, later, camera).await.unwrap();

    // Moving Tuesday onto Monday drags its packed gear into the clash: refused.
    let mut sp = sqlx::Connection::begin(&mut *tx).await.unwrap();
    let moved = sqlx::query!(
        "UPDATE appointments SET starts_at = '2099-05-03 10:00Z', ends_at = '2099-05-03 12:00Z'
          WHERE pkid = $1",
        tuesday
    )
    .execute(&mut *sp)
    .await;
    assert!(refusal(moved).contains("package_items_no_double_booking"));
    sp.rollback().await.unwrap();
    // Archiving the other package frees the piece for the overlapping one.
    sqlx::query!(
        "UPDATE packages SET archived_at = now() WHERE pkid = $1",
        crate1
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    pack(&mut tx, other, camera).await.unwrap();

    // Gear that isn't Ready can't be packed.
    let broken = add_item(&mut tx, model).await.unwrap();
    set_gear_state(&mut tx, broken, "damaged").await.unwrap();
    let mut sp = sqlx::Connection::begin(&mut *tx).await.unwrap();
    assert!(refusal(pack(&mut sp, later, broken).await).contains("only gear in the Ready state"));
    sp.rollback().await.unwrap();

    // Packed before out, out before in.
    let mut sp = sqlx::Connection::begin(&mut *tx).await.unwrap();
    let out = sqlx::query!(
        "UPDATE package_items SET checked_out_at = now() WHERE package_id = $1",
        later
    )
    .execute(&mut *sp)
    .await;
    assert!(refusal(out).contains("package_items_packed_before_out"));
    sp.rollback().await.unwrap();
    let mut sp = sqlx::Connection::begin(&mut *tx).await.unwrap();
    let back = sqlx::query!(
        "UPDATE package_items SET packed_at = now(), checked_in_at = now() WHERE pkid = $1",
        row
    )
    .execute(&mut *sp)
    .await;
    assert!(refusal(back).contains("package_items_in_needs_out"));
    sp.rollback().await.unwrap();

    // Supplies are consumables only.
    let mut sp = sqlx::Connection::begin(&mut *tx).await.unwrap();
    let supply = sqlx::query!(
        "INSERT INTO package_supplies (calendar_id, package_id, model_id, quantity)
         SELECT calendar_id, pkid, $2, 4 FROM packages WHERE pkid = $1",
        later,
        model
    )
    .execute(&mut *sp)
    .await;
    assert!(refusal(supply).contains("package_supplies_model_counted"));
    sp.rollback().await.unwrap();
}

#[sqlx::test]
async fn rented_pieces_only_sit_on_a_rental_need(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let video = video(&mut tx, "Main").await;
    let shoot = add_appointment(
        &mut tx,
        video,
        "Shoot",
        "2099-05-03 09:00Z",
        "2099-05-03 17:00Z",
    )
    .await
    .unwrap();
    let rental = add_shoot_need(&mut tx, shoot, "Two more lights", "rental", "0", None)
        .await
        .unwrap();
    let lunch = add_shoot_need(&mut tx, shoot, "Lunch", "food", "4 hours", None)
        .await
        .unwrap();
    let model = add_model(&mut tx, "Aputure 600d", "gear").await;
    let light = add_item(&mut tx, model).await.unwrap();
    let hire = |need: Uuid, item: Uuid| {
        sqlx::query!(
            "INSERT INTO rental_items (calendar_id, need_id, need_type, item_id)
             SELECT calendar_id, pkid, workflow_subtype, $2 FROM shoot_needs WHERE pkid = $1",
            need,
            item
        )
    };
    let mut sp = sqlx::Connection::begin(&mut *tx).await.unwrap();
    assert!(refusal(hire(lunch, light).execute(&mut *sp).await).contains("need_type"));
    sp.rollback().await.unwrap();
    hire(rental, light).execute(&mut *tx).await.unwrap();

    // A need holding rented pieces stays a rental.
    let mut sp = sqlx::Connection::begin(&mut *tx).await.unwrap();
    let food_workflow = sqlx::query_scalar!(
        "SELECT w.pkid FROM workflows w WHERE w.kind = 'shoot_need' AND w.name = 'Food'"
    )
    .fetch_one(&mut *sp)
    .await
    .unwrap();
    let state = sqlx::query_scalar!(
        "SELECT state_id FROM workflow_state_usage WHERE workflow_id = $1 AND is_initial",
        food_workflow
    )
    .fetch_one(&mut *sp)
    .await
    .unwrap();
    let changed = sqlx::query!(
        "UPDATE shoot_needs SET workflow_subtype = 'food', workflow_id = $2, state_id = $3
          WHERE pkid = $1",
        rental,
        food_workflow,
        state
    )
    .execute(&mut *sp)
    .await;
    assert!(refusal(changed).contains("rental_items_on_rental"));
    sp.rollback().await.unwrap();

    // One hire per piece at a time.
    let other = add_shoot_need(&mut tx, shoot, "Backup lights", "rental", "0", None)
        .await
        .unwrap();
    let mut sp = sqlx::Connection::begin(&mut *tx).await.unwrap();
    assert!(refusal(hire(other, light).execute(&mut *sp).await).contains("rental_items_one_hire"));
    sp.rollback().await.unwrap();
}

#[sqlx::test]
async fn the_problems_report_flags_short_broken_unscanned_and_missing_gear(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let video = video(&mut tx, "Main").await;
    let ahead = add_appointment(&mut tx, video, "Ahead", &at(48), &at(52))
        .await
        .unwrap();
    let started = add_appointment(&mut tx, video, "Started", &at(-1), &at(3))
        .await
        .unwrap();
    let over = add_appointment(&mut tx, video, "Over", &at(-10), &at(-6))
        .await
        .unwrap();
    let camera_model = add_model(&mut tx, "Sony FX3", "gear").await;
    let aa = add_model(&mut tx, "AA battery", "consumable").await;

    // Ahead: needs two cameras and 8 batteries, has one camera (now damaged) and 4 batteries.
    let crate1 = add_package(&mut tx, ahead, "Crate 1").await.unwrap();
    for (model, quantity) in [(camera_model, 2), (aa, 8)] {
        sqlx::query!(
            "INSERT INTO package_needs (calendar_id, package_id, model_id, quantity)
             SELECT calendar_id, pkid, $2, $3 FROM packages WHERE pkid = $1",
            crate1,
            model,
            quantity
        )
        .execute(&mut *tx)
        .await
        .unwrap();
    }
    sqlx::query!(
        "INSERT INTO package_supplies (calendar_id, package_id, model_id, quantity)
         SELECT calendar_id, pkid, $2, 4 FROM packages WHERE pkid = $1",
        crate1,
        aa
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let cam_a = add_item(&mut tx, camera_model).await.unwrap();
    pack(&mut tx, crate1, cam_a).await.unwrap();
    set_gear_state(&mut tx, cam_a, "damaged").await.unwrap();
    sqlx::query!(
        "INSERT INTO equipment_issues (item_id, description) VALUES ($1, 'cracked hot shoe')",
        cam_a
    )
    .execute(&mut *tx)
    .await
    .unwrap();

    // Started: packed but never checked out.
    let crate2 = add_package(&mut tx, started, "Crate 2").await.unwrap();
    let cam_b = add_item(&mut tx, camera_model).await.unwrap();
    pack(&mut tx, crate2, cam_b).await.unwrap();

    // Over: checked out and never back.
    let crate3 = add_package(&mut tx, over, "Crate 3").await.unwrap();
    let cam_c = add_item(&mut tx, camera_model).await.unwrap();
    let row = pack(&mut tx, crate3, cam_c).await.unwrap();
    sqlx::query!(
        "UPDATE package_items SET packed_at = now() - interval '11 hours',
                checked_out_at = now() - interval '10 hours' WHERE pkid = $1",
        row
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let tag = |item| {
        let pool = pool.clone();
        async move {
            let mut conn = pool.acquire().await.unwrap();
            asset_tag(&mut conn, item).await
        }
    };
    let (a, b, c) = (tag(cam_a).await, tag(cam_b).await, tag(cam_c).await);
    let mut rows: Vec<(String, String, String)> = sqlx::query!(
        r#"SELECT problem AS "problem!", label AS "label!", severity AS "severity!"
             FROM schedule_problems
            WHERE problem IN ('package_short', 'gear_has_issue', 'gear_not_ready',
                              'gear_not_checked_out', 'gear_not_returned')"#
    )
    .fetch_all(&pool)
    .await
    .unwrap()
    .into_iter()
    .map(|r| (r.problem, r.label, r.severity))
    .collect();
    rows.sort();
    let w = |p: &str, l: String, s: &str| (p.to_string(), l, s.to_string());
    assert_eq!(
        rows,
        vec![
            w(
                "gear_has_issue",
                format!("Sony FX3 #{a}: cracked hot shoe"),
                "warning"
            ),
            w(
                "gear_not_checked_out",
                format!("Sony FX3 #{b}: Crate 2"),
                "problem"
            ),
            w(
                "gear_not_ready",
                format!("Sony FX3 #{a}: Damaged"),
                "warning"
            ),
            w(
                "gear_not_returned",
                format!("Sony FX3 #{c}: Crate 3"),
                "problem"
            ),
            w(
                "package_short",
                "Crate 1: AA battery 4 of 8".to_string(),
                "warning"
            ),
            w(
                "package_short",
                "Crate 1: Sony FX3 1 of 2".to_string(),
                "warning"
            ),
        ]
    );
}
