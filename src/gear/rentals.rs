//! Rented gear: each rented piece is entered on its rental shoot need as an equipment item with
//! its own asset tag sticker, so it is packed, checked out and checked back in like the
//! company's own gear. Entering one needs modify on the Shoot needs screen on the need's
//! calendar, as arranging the hire does. Returning (or cancelling) the hire archives the
//! pieces.

use axum::{
    extract::{Path, State},
    response::Response,
    routing::post,
    Form, Router,
};
use serde::Deserialize;
use sqlx::PgConnection;
use tower_sessions::Session;
use uuid::Uuid;

use super::{equipment::Piece, finish, KIND};
use crate::{
    access::Permission,
    audit::RequestMeta,
    auth::SignedIn,
    crud::{self, write, ListResource, Resource},
    error::AppError,
    planning::database_error,
    shoots::needs::ShootNeeds,
    AppState,
};

pub fn routes() -> Router<AppState> {
    Router::new().route(&format!("{}/{{id}}/rent", ShootNeeds::PATH), post(rent))
}

/// The pieces rented on a need, by model and asset tag.
pub async fn rented(conn: &mut PgConnection, need_id: Uuid) -> Result<Vec<Piece>, sqlx::Error> {
    Ok(sqlx::query!(
        r#"SELECT i.pkid, m.name || ' #' || i.asset_tag
                    || coalesce(', serial ' || i.serial_number, '')
                    || coalesce(' (' || i.nickname || ')', '') AS "label!"
             FROM rental_items r
             JOIN equipment_items i ON i.pkid = r.item_id
             JOIN equipment_models m ON m.pkid = i.model_id
            WHERE r.need_id = $1 AND r.archived_at IS NULL
            ORDER BY i.asset_tag"#,
        need_id
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|p| Piece {
        pkid: p.pkid,
        label: p.label,
    })
    .collect())
}

/// When a rental need is returned or called off, its pieces go back: the rows and the items
/// are archived. Called after the need moves to `to_state_id`.
pub async fn after_step(
    conn: &mut PgConnection,
    need_id: Uuid,
    to_state_id: Uuid,
) -> Result<(), sqlx::Error> {
    let gone = sqlx::query_scalar!(
        r#"SELECT code IN ('returned', 'not_needed') AS "gone!" FROM workflow_states WHERE pkid = $1"#,
        to_state_id
    )
    .fetch_one(&mut *conn)
    .await?;
    if !gone {
        return Ok(());
    }
    let items = sqlx::query_scalar!(
        "UPDATE rental_items SET archived_at = now()
          WHERE need_id = $1 AND archived_at IS NULL RETURNING item_id",
        need_id
    )
    .fetch_all(&mut *conn)
    .await?;
    sqlx::query!(
        "UPDATE equipment_contents SET removed_at = now()
          WHERE (item_id = ANY($1) OR container_id = ANY($1)) AND removed_at IS NULL",
        &items
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "UPDATE equipment_items SET archived_at = now() WHERE pkid = ANY($1) AND archived_at IS NULL",
        &items
    )
    .execute(conn)
    .await?;
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct RentForm {
    pub csrf_token: String,
    pub model_id: Uuid,
    #[serde(default)]
    pub serial_number: String,
    #[serde(default)]
    pub nickname: String,
}

/// Enters a rented piece on a rental need: a new item (Ready, with the next asset tag) and the
/// row that ties it to the hire. The database refuses it on a need of another type.
async fn rent(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    Form(form): Form<RentForm>,
) -> Result<Response, AppError> {
    let scope = crud::stored_scope::<ShootNeeds>(&state.pool, id).await?;
    let mut tx = write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        &form.csrf_token,
        ShootNeeds::need(Permission::Modify, scope),
    )
    .await?;
    let outcome = async {
        let at = workflow::start(&mut tx, &KIND, None, None)
            .await
            .map_err(database_error)?;
        let text = |s: &str| Some(s.trim().to_string()).filter(|s| !s.is_empty());
        let item = sqlx::query_scalar!(
            "INSERT INTO equipment_items (workflow_id, state_id, model_id, nest_rank, is_tagged,
                                          serial_number, nickname)
             SELECT $1, $2, m.pkid, m.nest_rank, m.is_tagged, $4, $5
               FROM equipment_models m WHERE m.pkid = $3 AND m.archived_at IS NULL
             RETURNING pkid",
            at.workflow_id,
            at.state_id,
            form.model_id,
            text(&form.serial_number),
            text(&form.nickname),
        )
        .fetch_optional(&mut *tx)
        .await?;
        let Some(item) = item else {
            return Ok(Err("Pick a model.".to_string()));
        };
        sqlx::query!(
            "INSERT INTO rental_items (calendar_id, need_id, item_id)
             SELECT calendar_id, pkid, $2 FROM shoot_needs WHERE pkid = $1",
            id,
            item
        )
        .execute(&mut *tx)
        .await?;
        Ok(Ok(()))
    }
    .await;
    finish::<ShootNeeds>(&state.pool, &signed_in, &form.csrf_token, id, tx, outcome).await
}
