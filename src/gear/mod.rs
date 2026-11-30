//! Gear: equipment models and tagged items, where each piece is kept and what it sits inside,
//! wear and damage reports (the Equipment screen); kit lists and persistent kits (the Kits
//! screen); and packages packed for an appointment, with their needs, items and counted
//! supplies, checked out and back in (the Packing screen, on the appointment's calendar).
//! Rented pieces come in on a rental shoot need (see [`rentals`]).
//!
//! Equipment and Kits are company-wide screens, so only a company-wide grant opens them.
//! Packing belongs to a calendar. Someone packing sees the names of models, kits and tagged
//! pieces they pick from, as someone booking a room sees the room names, but not the gear's
//! own pages. A piece can't be in two packages at overlapping times, and only Ready gear can be
//! added: the database refuses both.

pub mod equipment;
pub mod kits;
pub mod packing;
pub mod rentals;

use axum::{response::Response, Router};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::{
    auth::SignedIn,
    crud::{self, form::Choice, Resource},
    error::AppError,
    planning::choice,
    AppState,
};

pub const KIND: workflow::Kind = workflow::Kind("equipment");

pub fn router() -> Router<AppState> {
    Router::new()
        .merge(crud::resource_routes::<equipment::Models>())
        .merge(crud::resource_routes::<equipment::StorageLocations>())
        .merge(crud::resource_routes::<equipment::Items>())
        .merge(equipment::routes())
        .merge(crud::resource_routes::<equipment::Issues>())
        .merge(crud::resource_routes::<kits::KitLists>())
        .merge(crud::resource_routes::<kits::KitListLines>())
        .merge(crud::resource_routes::<kits::Kits>())
        .merge(crud::resource_routes::<packing::Packages>())
        .merge(packing::routes())
        .merge(crud::resource_routes::<packing::PackageNeeds>())
        .merge(crud::resource_routes::<packing::PackageSupplies>())
        .merge(crud::list_routes::<packing::PackedItems>())
        .merge(rentals::routes())
}

/// Live models, by name. `tagged` narrows to tagged gear (Some(true)) or consumables
/// (Some(false)).
pub async fn model_choices(
    conn: &mut PgConnection,
    tagged: Option<bool>,
) -> Result<Vec<Choice>, sqlx::Error> {
    Ok(sqlx::query!(
        r#"SELECT m.pkid, m.name || ' (' || k.label || ')' AS "label!"
             FROM equipment_models m JOIN equipment_kinds k ON k.pkid = m.kind_id
            WHERE m.archived_at IS NULL AND ($1::bool IS NULL OR m.is_tagged = $1)
            ORDER BY lower(m.name)"#,
        tagged
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|m| choice(m.pkid, m.label))
    .collect())
}

/// The live piece with this asset tag, as typed or scanned ('12', '#12' or ' 12 ').
pub async fn item_by_tag(conn: &mut PgConnection, tag: &str) -> Result<Option<Uuid>, sqlx::Error> {
    let Ok(tag) = tag.trim().trim_start_matches('#').parse::<i64>() else {
        return Ok(None);
    };
    sqlx::query_scalar!(
        "SELECT pkid FROM equipment_items WHERE asset_tag = $1 AND archived_at IS NULL",
        tag
    )
    .fetch_optional(conn)
    .await
}

/// The state with this code, such as 'in_use'.
pub async fn state_id(conn: &mut PgConnection, code: &str) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar!("SELECT pkid FROM workflow_states WHERE code = $1", code)
        .fetch_one(conn)
        .await
}

/// What an extra action on a record page came to: done, refused with words for the person,
/// or failed in the database (which may still be a rule refusing it).
pub type Outcome = Result<Result<(), String>, sqlx::Error>;

/// Commits an action that went through, or shows the record page again with the refusal.
pub async fn finish<R: Resource>(
    pool: &PgPool,
    signed_in: &SignedIn,
    csrf_token: &str,
    id: Uuid,
    tx: Transaction<'static, Postgres>,
    outcome: Outcome,
) -> Result<Response, AppError> {
    let result = match outcome {
        Ok(Ok(())) => tx.commit().await,
        Ok(Err(message)) => {
            drop(tx);
            return crud::record_page::<R>(pool, signed_in, csrf_token, id, None, Some(message))
                .await;
        }
        Err(err) => Err(err),
    };
    crud::after_action::<R>(pool, signed_in, csrf_token, id, result, R::explain).await
}
