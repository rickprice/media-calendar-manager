//! Moving a video or segment along its workflow: the stage it is in and the buttons for the
//! steps it can take. The workflow crate lists the steps and gives a friendly refusal; each
//! table's own `UPDATE` makes the move, and the database trigger has the last word.

use serde::Deserialize;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::error::AppError;

/// Where an item is in its workflow, for its page.
pub struct StageView {
    /// The workflow version, such as "Standard v1".
    pub workflow: String,
    /// The stage's name in that version.
    pub stage: String,
    /// One button per step it can take now.
    pub steps: Vec<workflow::Step>,
}

pub async fn stage_view(conn: &mut PgConnection, at: &workflow::At) -> Result<StageView, AppError> {
    let version = workflow::version(&mut *conn, at.workflow_id).await?;
    let stage = workflow::stages(&mut *conn, at.workflow_id)
        .await?
        .into_iter()
        .find(|s| s.state_id == at.state_id)
        .map(|s| s.label)
        .unwrap_or_default();
    let steps = workflow::steps_from(&mut *conn, at).await?;
    Ok(StageView {
        workflow: format!("{} v{}", version.name, version.version),
        stage,
        steps,
    })
}

/// A step button's form.
#[derive(Debug, Deserialize)]
pub struct StepForm {
    pub csrf_token: String,
    pub to_state_id: Uuid,
}

/// A table whose rows step along a workflow from their page, through [`step`]. Each table
/// locks its row and makes the move with its own `sqlx::query!`.
pub trait Stepped: crate::crud::Resource {
    /// The row's workflow and state, locked for update; None when there is no live row.
    fn lock(
        conn: &mut PgConnection,
        id: Uuid,
    ) -> impl std::future::Future<Output = Result<Option<workflow::At>, sqlx::Error>> + Send;

    /// Moves the row to `to_state_id` (the trigger checks the step).
    fn move_to(
        conn: &mut PgConnection,
        id: Uuid,
        to_state_id: Uuid,
    ) -> impl std::future::Future<Output = Result<(), sqlx::Error>> + Send;
}

/// Moves a row one step along its workflow: modify on its screen, where the row lives. The
/// crate words a refusal; the database trigger (and any rule of the table's own) has the last
/// word, shown on the page in words.
pub async fn step<R: Stepped>(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
    signed_in: crate::auth::SignedIn,
    session: tower_sessions::Session,
    meta: crate::audit::RequestMeta,
    axum::extract::Path(id): axum::extract::Path<Uuid>,
    axum::Form(form): axum::Form<StepForm>,
) -> Result<axum::response::Response, AppError> {
    use crate::{access::Permission, crud};
    let scope = crud::stored_scope::<R>(&state.pool, id).await?;
    let mut tx = crud::write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        &form.csrf_token,
        R::need(Permission::Modify, scope),
    )
    .await?;
    let at = R::lock(&mut tx, id).await?.ok_or(AppError::NotFound)?;
    match workflow::check_step(&mut tx, &at, form.to_state_id).await {
        Ok(()) => {}
        Err(workflow::Error::Refused(message)) => {
            drop(tx);
            return crud::record_page::<R>(
                &state.pool,
                &signed_in,
                &form.csrf_token,
                id,
                None,
                Some(message),
            )
            .await;
        }
        Err(err) => return Err(err.into()),
    }
    let result = async {
        R::move_to(&mut tx, id, form.to_state_id).await?;
        tx.commit().await
    }
    .await;
    crud::after_action::<R>(
        &state.pool,
        &signed_in,
        &form.csrf_token,
        id,
        result,
        R::explain,
    )
    .await
}
