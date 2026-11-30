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
