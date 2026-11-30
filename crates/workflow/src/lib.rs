//! Versioned workflows kept in Postgres: kinds, states, stages, steps and subtypes.
//!
//! The crate knows nothing about videos or gear. It owns `workflow_kinds`, `workflow_states`,
//! `workflows`, `workflow_state_usage`, `workflow_transitions`, `workflow_subtypes` and
//! `workflow_subtype_usage`, plus the step and frozen-version triggers and `workflow_attach`.
//! Their SQL lives in the app's `migrations/` folder (`0006_workflow.sql`), so there is one
//! migration history.
//!
//! The app keeps its own tables. Each tracked table starts from the same base columns and keys
//! (pkid, workflow_id, workflow_kind, state_id, archived_at) and is attached in its migration
//! with `SELECT workflow_attach('<table>', '<kind>')`, which adds the step trigger.
//!
//! Every function takes the caller's open connection or transaction, so the app's access checks
//! and audit settings (`app.user_id`, `app.request_id`) cover whatever the crate writes. To move
//! an item, the app asks [`steps_from`] for the buttons, calls [`check_step`] for a friendly
//! refusal, then runs its own `UPDATE` in the same transaction; the trigger has the last word.
//!
//! Nothing is ever deleted. A published version is frozen. Taking a stage, step or subtype out
//! of a draft copies the draft without it and discards the old copy, so the functions that do
//! that return the draft's new id.

use sqlx::{postgres::types::PgInterval, PgConnection};
use uuid::Uuid;

/// A kind of tracked thing, by its stable code in `workflow_kinds`: `Kind("video")`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Kind(pub &'static str);

impl Kind {
    pub const fn code(&self) -> &'static str {
        self.0
    }
}

/// The app's side: each tracked row type names its kind once.
pub trait Tracked {
    const KIND: Kind;
}

/// Where an item is now: its workflow version and its state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct At {
    pub workflow_id: Uuid,
    pub state_id: Uuid,
}

/// One step an item can take from where it is: one button.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub to_state_id: Uuid,
    /// The state it leads to, by code.
    pub code: String,
    /// The button text: the step's own label, else the stage's name.
    pub label: String,
}

/// Where a version is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Being built; can change.
    Draft,
    /// Frozen and offered for new items.
    Published,
    /// Frozen, no longer offered; items already on it keep it.
    Retired,
    /// A draft that was thrown away (or replaced by a copy without something).
    Discarded,
}

impl Status {
    fn of(published: bool, archived: bool) -> Self {
        match (published, archived) {
            (false, false) => Status::Draft,
            (true, false) => Status::Published,
            (true, true) => Status::Retired,
            (false, true) => Status::Discarded,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Status::Draft => "Draft",
            Status::Published => "Published",
            Status::Retired => "Retired",
            Status::Discarded => "Discarded",
        }
    }
}

/// One version of one named workflow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub pkid: Uuid,
    pub kind: String,
    pub kind_label: String,
    pub name: String,
    pub version: i32,
    pub description: String,
    pub status: Status,
    pub is_default: bool,
}

/// A version offered for new items.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offered {
    pub pkid: Uuid,
    pub name: String,
    pub version: i32,
    pub is_default: bool,
}

/// One stage of a version: a state, in order, with its name there and its deadline.
#[derive(Debug, Clone, PartialEq)]
pub struct Stage {
    pub state_id: Uuid,
    pub code: String,
    /// The name people see: the version's own label, else the state's.
    pub label: String,
    /// The version's own label, if it gave one.
    pub own_label: Option<String>,
    pub sort_order: i32,
    pub is_initial: bool,
    /// Leave this stage this long before the item is due; negative = after it.
    pub due_before: Option<PgInterval>,
    /// The same, as Postgres writes it ("3 days", "-1 days", "12:00:00").
    pub due_before_text: Option<String>,
}

/// One allowed step in a version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transition {
    pub pkid: Uuid,
    pub from_state_id: Uuid,
    pub to_state_id: Uuid,
    pub from_label: String,
    pub to_label: String,
    pub label: Option<String>,
    pub sort_order: i32,
}

/// A row of a lookup table: a kind, a state or a subtype.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lookup {
    pub pkid: Uuid,
    pub code: String,
    pub label: String,
    pub is_active: bool,
}

/// What a draft's stage should be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageInput {
    pub state_id: Uuid,
    /// None = use the state's own label.
    pub label: Option<String>,
    pub sort_order: i32,
    pub is_initial: bool,
    /// A length of time as Postgres reads it ("3 days", "-1 day", "12 hours"); None = none.
    pub due_before: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),

    /// No such workflow version, state or step.
    #[error("not found")]
    NotFound,

    /// The rules say no; the message is written for people.
    #[error("{0}")]
    Refused(String),
}

fn refused<T>(message: impl Into<String>) -> Result<T, Error> {
    Err(Error::Refused(message.into()))
}

// ===== Lookups =====

/// The active kinds, in order.
pub async fn kinds(db: &mut PgConnection) -> Result<Vec<Lookup>, Error> {
    Ok(sqlx::query_as!(
        Lookup,
        "SELECT pkid, code, label, is_active FROM workflow_kinds
          WHERE is_active ORDER BY sort_order, label"
    )
    .fetch_all(db)
    .await?)
}

/// Every state, active or not, in order.
pub async fn states(db: &mut PgConnection) -> Result<Vec<Lookup>, Error> {
    Ok(sqlx::query_as!(
        Lookup,
        "SELECT pkid, code, label, is_active FROM workflow_states ORDER BY sort_order, label"
    )
    .fetch_all(db)
    .await?)
}

/// Adds a state to the shared set, at the end of the order. Its code is made from the label;
/// a label with no letters, or one that makes a code already taken, is refused by the table's
/// constraints (`workflow_states_code_check`, `workflow_states_code_key`).
pub async fn add_state(db: &mut PgConnection, label: &str) -> Result<Uuid, Error> {
    let label = label.trim();
    Ok(sqlx::query_scalar!(
        "INSERT INTO workflow_states (code, label, sort_order)
         SELECT $1, $2, coalesce(max(sort_order), 0) + 10 FROM workflow_states
         RETURNING pkid",
        code_from(label),
        label
    )
    .fetch_one(db)
    .await?)
}

/// Renames a state or switches it off. Its code never changes, since the app may name it.
pub async fn update_state(
    db: &mut PgConnection,
    state_id: Uuid,
    label: &str,
    is_active: bool,
) -> Result<(), Error> {
    let done = sqlx::query!(
        "UPDATE workflow_states SET label = $2, is_active = $3 WHERE pkid = $1",
        state_id,
        label.trim(),
        is_active
    )
    .execute(db)
    .await?;
    if done.rows_affected() == 0 {
        return Err(Error::NotFound);
    }
    Ok(())
}

/// A stable code from a label: "Colour grading" becomes "colour_grading".
pub fn code_from(label: &str) -> String {
    let mut code = String::new();
    for c in label.trim().to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            code.push(c);
        } else if !code.is_empty() && !code.ends_with('_') {
            code.push('_');
        }
    }
    let code = code.trim_end_matches('_');
    let code = code.trim_start_matches(|c: char| c.is_ascii_digit() || c == '_');
    code.chars()
        .take(63)
        .collect::<String>()
        .trim_end_matches('_')
        .to_string()
}

/// A kind's active subtypes (such as the shoot-need types), in order.
pub async fn subtypes(db: &mut PgConnection, kind: &Kind) -> Result<Vec<Lookup>, Error> {
    Ok(sqlx::query_as!(
        Lookup,
        "SELECT pkid, code, label, is_active FROM workflow_subtypes
          WHERE kind = $1 AND is_active ORDER BY sort_order, label",
        kind.code()
    )
    .fetch_all(db)
    .await?)
}

/// The active subtypes of a version's kind, in order: the types it could be tagged for.
pub async fn subtypes_for(db: &mut PgConnection, workflow_id: Uuid) -> Result<Vec<Lookup>, Error> {
    Ok(sqlx::query_as!(
        Lookup,
        "SELECT s.pkid, s.code, s.label, s.is_active
           FROM workflows w JOIN workflow_subtypes s ON s.kind = w.kind
          WHERE w.pkid = $1 AND s.is_active ORDER BY s.sort_order, s.label",
        workflow_id
    )
    .fetch_all(db)
    .await?)
}

// ===== Versions =====

/// One version, whatever its status.
pub async fn version(db: &mut PgConnection, workflow_id: Uuid) -> Result<Version, Error> {
    let row = sqlx::query!(
        r#"SELECT w.pkid, w.kind, k.label AS kind_label, w.name, w.version, w.description,
                  w.published_at IS NOT NULL AS "published!", w.archived_at IS NOT NULL AS "archived!",
                  w.is_default
             FROM workflows w JOIN workflow_kinds k ON k.code = w.kind
            WHERE w.pkid = $1"#,
        workflow_id
    )
    .fetch_optional(db)
    .await?
    .ok_or(Error::NotFound)?;
    Ok(Version {
        pkid: row.pkid,
        kind: row.kind,
        kind_label: row.kind_label,
        name: row.name,
        version: row.version,
        description: row.description,
        status: Status::of(row.published, row.archived),
        is_default: row.is_default,
    })
}

/// Every version of the same named workflow, newest first, discarded drafts left out.
pub async fn versions_like(
    db: &mut PgConnection,
    workflow_id: Uuid,
) -> Result<Vec<Version>, Error> {
    let rows = sqlx::query!(
        r#"SELECT w.pkid, w.kind, k.label AS kind_label, w.name, w.version, w.description,
                  w.published_at IS NOT NULL AS "published!", w.archived_at IS NOT NULL AS "archived!",
                  w.is_default
             FROM workflows me
             JOIN workflows w ON w.kind = me.kind AND lower(w.name) = lower(me.name)
             JOIN workflow_kinds k ON k.code = w.kind
            WHERE me.pkid = $1 AND (w.published_at IS NOT NULL OR w.archived_at IS NULL)
            ORDER BY w.version DESC"#,
        workflow_id
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| Version {
            pkid: row.pkid,
            kind: row.kind,
            kind_label: row.kind_label,
            name: row.name,
            version: row.version,
            description: row.description,
            status: Status::of(row.published, row.archived),
            is_default: row.is_default,
        })
        .collect())
}

/// The versions offered for a new item of `kind`: published and not retired, the default
/// first. With a subtype, only those tagged for it.
pub async fn offered(
    db: &mut PgConnection,
    kind: &Kind,
    subtype: Option<&str>,
) -> Result<Vec<Offered>, Error> {
    Ok(sqlx::query_as!(
        Offered,
        "SELECT w.pkid, w.name, w.version, w.is_default
           FROM workflows w
          WHERE w.kind = $1 AND w.published_at IS NOT NULL AND w.archived_at IS NULL
            AND ($2::text IS NULL OR EXISTS (SELECT 1 FROM workflow_subtype_usage t
                                              WHERE t.workflow_id = w.pkid AND t.subtype = $2))
          ORDER BY w.is_default DESC, lower(w.name), w.version DESC",
        kind.code(),
        subtype
    )
    .fetch_all(db)
    .await?)
}

/// The subtypes a version is tagged for, by code.
pub async fn tags(db: &mut PgConnection, workflow_id: Uuid) -> Result<Vec<String>, Error> {
    Ok(sqlx::query_scalar!(
        "SELECT t.subtype FROM workflow_subtype_usage t
           JOIN workflow_subtypes s ON s.kind = t.workflow_kind AND s.code = t.subtype
          WHERE t.workflow_id = $1 ORDER BY s.sort_order",
        workflow_id
    )
    .fetch_all(db)
    .await?)
}

/// A friendly check that a version serves `subtype`; the tracked table's key has the last word.
pub async fn check_subtype(
    db: &mut PgConnection,
    workflow_id: Uuid,
    subtype: &str,
) -> Result<(), Error> {
    let tagged = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM workflow_subtype_usage
                           WHERE workflow_id = $1 AND subtype = $2) AS "tagged!""#,
        workflow_id,
        subtype
    )
    .fetch_one(db)
    .await?;
    if tagged {
        Ok(())
    } else {
        refused("That workflow isn't meant for this type.")
    }
}

/// Where a new item starts: on `workflow_id` if given (it must be offered), else on the first
/// offered version (the default, when it serves the subtype), in that version's starting stage.
pub async fn start(
    db: &mut PgConnection,
    kind: &Kind,
    workflow_id: Option<Uuid>,
    subtype: Option<&str>,
) -> Result<At, Error> {
    let offered = offered(&mut *db, kind, subtype).await?;
    let chosen = match workflow_id {
        Some(id) => offered.iter().find(|o| o.pkid == id),
        None => offered.first(),
    };
    let Some(chosen) = chosen else {
        return refused(match workflow_id {
            Some(_) => "That workflow isn't offered for this.",
            None => "No published workflow is offered for this yet.",
        });
    };
    let state_id = sqlx::query_scalar!(
        "SELECT state_id FROM workflow_state_usage WHERE workflow_id = $1 AND is_initial",
        chosen.pkid
    )
    .fetch_one(db)
    .await?;
    Ok(At {
        workflow_id: chosen.pkid,
        state_id,
    })
}

/// The version's stages, in order.
pub async fn stages(db: &mut PgConnection, workflow_id: Uuid) -> Result<Vec<Stage>, Error> {
    Ok(sqlx::query_as!(
        Stage,
        r#"SELECT u.state_id, s.code, coalesce(u.label, s.label) AS "label!",
                  u.label AS own_label, u.sort_order, u.is_initial, u.due_before,
                  u.due_before::text AS due_before_text
             FROM workflow_state_usage u JOIN workflow_states s ON s.pkid = u.state_id
            WHERE u.workflow_id = $1
            ORDER BY u.sort_order"#,
        workflow_id
    )
    .fetch_all(db)
    .await?)
}

/// The version's allowed steps, by where they start, then in button order.
pub async fn transitions(
    db: &mut PgConnection,
    workflow_id: Uuid,
) -> Result<Vec<Transition>, Error> {
    Ok(sqlx::query_as!(
        Transition,
        r#"SELECT t.pkid, t.from_state_id, t.to_state_id,
                  coalesce(fu.label, fs.label) AS "from_label!",
                  coalesce(tu.label, ts.label) AS "to_label!",
                  t.label, t.sort_order
             FROM workflow_transitions t
             JOIN workflow_state_usage fu ON fu.workflow_id = t.workflow_id AND fu.state_id = t.from_state_id
             JOIN workflow_states fs ON fs.pkid = t.from_state_id
             JOIN workflow_state_usage tu ON tu.workflow_id = t.workflow_id AND tu.state_id = t.to_state_id
             JOIN workflow_states ts ON ts.pkid = t.to_state_id
            WHERE t.workflow_id = $1
            ORDER BY fu.sort_order, t.sort_order"#,
        workflow_id
    )
    .fetch_all(db)
    .await?)
}

// ===== Moving items =====

/// The steps an item can take from where it is, in button order.
pub async fn steps_from(db: &mut PgConnection, at: &At) -> Result<Vec<Step>, Error> {
    Ok(sqlx::query_as!(
        Step,
        r#"SELECT t.to_state_id, s.code, coalesce(t.label, u.label, s.label) AS "label!"
             FROM workflow_transitions t
             JOIN workflow_state_usage u ON u.workflow_id = t.workflow_id AND u.state_id = t.to_state_id
             JOIN workflow_states s ON s.pkid = t.to_state_id
            WHERE t.workflow_id = $1 AND t.from_state_id = $2
            ORDER BY t.sort_order"#,
        at.workflow_id,
        at.state_id
    )
    .fetch_all(db)
    .await?)
}

/// A friendly check that an item may step to `to_state_id`; the trigger has the last word.
pub async fn check_step(db: &mut PgConnection, at: &At, to_state_id: Uuid) -> Result<(), Error> {
    if steps_from(db, at)
        .await?
        .iter()
        .any(|s| s.to_state_id == to_state_id)
    {
        Ok(())
    } else {
        refused("That step isn't allowed from where this is now.")
    }
}

/// A friendly check that an item may move to another version, keeping its stage.
pub async fn check_move(db: &mut PgConnection, at: &At, to_workflow_id: Uuid) -> Result<(), Error> {
    let row = sqlx::query!(
        r#"SELECT (to_w.published_at IS NOT NULL AND to_w.archived_at IS NULL) AS "offered!",
                  to_w.kind = from_w.kind AS "same_kind!",
                  EXISTS (SELECT 1 FROM workflow_state_usage
                           WHERE workflow_id = to_w.pkid AND state_id = $3) AS "has_stage!"
             FROM workflows to_w, workflows from_w
            WHERE to_w.pkid = $2 AND from_w.pkid = $1"#,
        at.workflow_id,
        to_workflow_id,
        at.state_id
    )
    .fetch_optional(db)
    .await?
    .ok_or(Error::NotFound)?;
    if !row.same_kind {
        refused("That workflow is for something else.")
    } else if !row.offered {
        refused("Items can only move to a published, current workflow.")
    } else if !row.has_stage {
        refused("That workflow has no stage matching where this is now.")
    } else {
        Ok(())
    }
}

// ===== Building versions =====

/// The version, if it is a draft that can still change.
async fn draft(db: &mut PgConnection, workflow_id: Uuid) -> Result<Version, Error> {
    let v = version(db, workflow_id).await?;
    match v.status {
        Status::Draft => Ok(v),
        Status::Discarded => refused("That draft was discarded."),
        _ => refused("That version is published, so it can't change. Make a new version."),
    }
}

/// Starts a new workflow: version 1, a draft with no stages yet.
pub async fn create(
    db: &mut PgConnection,
    kind: &str,
    name: &str,
    description: &str,
) -> Result<Uuid, Error> {
    let name = name.trim();
    let taken = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM workflows
                           WHERE kind = $1 AND lower(name) = lower($2)
                             AND (published_at IS NOT NULL OR archived_at IS NULL)) AS "taken!""#,
        kind,
        name
    )
    .fetch_one(&mut *db)
    .await?;
    if taken {
        return refused(
            "There is already a workflow with that name for this kind; make a new version of it instead.",
        );
    }
    Ok(sqlx::query_scalar!(
        "INSERT INTO workflows (kind, name, version, description) VALUES ($1, $2, 1, $3)
         RETURNING pkid",
        kind,
        name,
        description
    )
    .fetch_one(db)
    .await?)
}

/// Changes what a version says about itself. Allowed on published versions too.
pub async fn describe(
    db: &mut PgConnection,
    workflow_id: Uuid,
    description: &str,
) -> Result<(), Error> {
    let done = sqlx::query!(
        "UPDATE workflows SET description = $2
          WHERE pkid = $1 AND (published_at IS NOT NULL OR archived_at IS NULL)",
        workflow_id,
        description
    )
    .execute(db)
    .await?;
    if done.rows_affected() == 0 {
        return Err(Error::NotFound);
    }
    Ok(())
}

/// Adds a stage to a draft, or changes one it has. Making a stage the start takes that from
/// whichever stage had it.
pub async fn set_stage(
    db: &mut PgConnection,
    workflow_id: Uuid,
    input: &StageInput,
) -> Result<(), Error> {
    draft(&mut *db, workflow_id).await?;
    let due = input
        .due_before
        .as_deref()
        .map(str::trim)
        .filter(|d| !d.is_empty());
    let check = sqlx::query!(
        r#"SELECT ($1::text IS NULL OR pg_input_is_valid($1, 'interval')) AS "due_ok!",
                  (SELECT is_active FROM workflow_states WHERE pkid = $2) AS "active?",
                  EXISTS (SELECT 1 FROM workflow_state_usage
                           WHERE workflow_id = $3 AND state_id = $2) AS "used!""#,
        due,
        input.state_id,
        workflow_id
    )
    .fetch_one(&mut *db)
    .await?;
    if !check.due_ok {
        return refused(
            "Give the deadline as a length of time, such as 3 days, 12 hours or -1 day.",
        );
    }
    match (check.active, check.used) {
        (None, _) => return Err(Error::NotFound),
        (Some(false), false) => {
            return refused("That state is switched off, so it can't be added.")
        }
        _ => {}
    }
    if input.is_initial {
        sqlx::query!(
            "UPDATE workflow_state_usage SET is_initial = FALSE
              WHERE workflow_id = $1 AND is_initial AND state_id <> $2",
            workflow_id,
            input.state_id
        )
        .execute(&mut *db)
        .await?;
    }
    let label = input
        .label
        .as_deref()
        .map(str::trim)
        .filter(|l| !l.is_empty());
    sqlx::query!(
        "INSERT INTO workflow_state_usage
             (workflow_id, state_id, label, sort_order, is_initial, due_before)
         VALUES ($1, $2, $3, $4, $5, $6::text::interval)
         ON CONFLICT (workflow_id, state_id) DO UPDATE
            SET label = EXCLUDED.label, sort_order = EXCLUDED.sort_order,
                is_initial = EXCLUDED.is_initial, due_before = EXCLUDED.due_before",
        workflow_id,
        input.state_id,
        label,
        input.sort_order,
        input.is_initial,
        due
    )
    .execute(db)
    .await?;
    Ok(())
}

/// What to leave out when copying a version.
#[derive(Default)]
struct Without<'a> {
    stage: Option<Uuid>,
    step: Option<Uuid>,
    tag: Option<&'a str>,
}

/// Copies a version into a new draft numbered `number`, leaving out what `without` names (a
/// stage takes its steps with it). Returns the copy's id.
async fn copy(
    db: &mut PgConnection,
    from: Uuid,
    number: i32,
    without: Without<'_>,
) -> Result<Uuid, Error> {
    let new_id = sqlx::query_scalar!(
        "INSERT INTO workflows (kind, name, version, description)
         SELECT kind, name, $2, description FROM workflows WHERE pkid = $1
         RETURNING pkid",
        from,
        number
    )
    .fetch_one(&mut *db)
    .await?;
    sqlx::query!(
        "INSERT INTO workflow_state_usage
             (workflow_id, state_id, label, sort_order, is_initial, due_before)
         SELECT $2, state_id, label, sort_order, is_initial, due_before
           FROM workflow_state_usage
          WHERE workflow_id = $1 AND state_id IS DISTINCT FROM $3",
        from,
        new_id,
        without.stage
    )
    .execute(&mut *db)
    .await?;
    sqlx::query!(
        "INSERT INTO workflow_transitions (workflow_id, from_state_id, to_state_id, label, sort_order)
         SELECT $2, from_state_id, to_state_id, label, sort_order
           FROM workflow_transitions
          WHERE workflow_id = $1 AND pkid IS DISTINCT FROM $4
            AND from_state_id IS DISTINCT FROM $3 AND to_state_id IS DISTINCT FROM $3",
        from,
        new_id,
        without.stage,
        without.step
    )
    .execute(&mut *db)
    .await?;
    sqlx::query!(
        "INSERT INTO workflow_subtype_usage (workflow_id, workflow_kind, subtype)
         SELECT $2, workflow_kind, subtype
           FROM workflow_subtype_usage
          WHERE workflow_id = $1 AND subtype IS DISTINCT FROM $3",
        from,
        new_id,
        without.tag
    )
    .execute(db)
    .await?;
    Ok(new_id)
}

/// Replaces a draft with a copy of itself without something: the old one is discarded first,
/// so the copy can take its version number.
async fn replace_draft(
    db: &mut PgConnection,
    workflow_id: Uuid,
    without: Without<'_>,
) -> Result<Uuid, Error> {
    let v = draft(&mut *db, workflow_id).await?;
    sqlx::query!(
        "UPDATE workflows SET archived_at = now() WHERE pkid = $1",
        workflow_id
    )
    .execute(&mut *db)
    .await?;
    copy(db, workflow_id, v.version, without).await
}

/// Takes a stage, and every step to or from it, out of a draft. Returns the draft's new id.
pub async fn remove_stage(
    db: &mut PgConnection,
    workflow_id: Uuid,
    state_id: Uuid,
) -> Result<Uuid, Error> {
    replace_draft(
        db,
        workflow_id,
        Without {
            stage: Some(state_id),
            ..Without::default()
        },
    )
    .await
}

/// Adds an allowed step to a draft, as the last button from its stage.
pub async fn add_step(
    db: &mut PgConnection,
    workflow_id: Uuid,
    from_state_id: Uuid,
    to_state_id: Uuid,
    label: Option<&str>,
) -> Result<(), Error> {
    draft(&mut *db, workflow_id).await?;
    if from_state_id == to_state_id {
        return refused("A step has to lead to a different stage.");
    }
    let row = sqlx::query!(
        r#"SELECT count(*) FILTER (WHERE state_id IN ($2, $3)) AS "stages!",
                  EXISTS (SELECT 1 FROM workflow_transitions
                           WHERE workflow_id = $1 AND from_state_id = $2 AND to_state_id = $3) AS "exists!"
             FROM workflow_state_usage WHERE workflow_id = $1"#,
        workflow_id,
        from_state_id,
        to_state_id
    )
    .fetch_one(&mut *db)
    .await?;
    if row.stages != 2 {
        return refused("Both ends of a step must be stages of this workflow.");
    }
    if row.exists {
        return refused("That step is already there.");
    }
    let label = label.map(str::trim).filter(|l| !l.is_empty());
    sqlx::query!(
        "INSERT INTO workflow_transitions (workflow_id, from_state_id, to_state_id, label, sort_order)
         SELECT $1, $2, $3, $4, coalesce(max(sort_order), 0) + 10
           FROM workflow_transitions WHERE workflow_id = $1",
        workflow_id,
        from_state_id,
        to_state_id,
        label
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Takes one step out of a draft. Returns the draft's new id.
pub async fn remove_step(
    db: &mut PgConnection,
    workflow_id: Uuid,
    step_id: Uuid,
) -> Result<Uuid, Error> {
    let found = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM workflow_transitions
                           WHERE pkid = $1 AND workflow_id = $2) AS "found!""#,
        step_id,
        workflow_id
    )
    .fetch_one(&mut *db)
    .await?;
    if !found {
        return Err(Error::NotFound);
    }
    replace_draft(
        db,
        workflow_id,
        Without {
            step: Some(step_id),
            ..Without::default()
        },
    )
    .await
}

/// Tags a draft as serving a subtype of its kind. Tags freeze with the version.
pub async fn tag(db: &mut PgConnection, workflow_id: Uuid, subtype: &str) -> Result<(), Error> {
    let v = draft(&mut *db, workflow_id).await?;
    let known = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM workflow_subtypes
                           WHERE kind = $1 AND code = $2 AND is_active) AS "known!""#,
        v.kind,
        subtype
    )
    .fetch_one(&mut *db)
    .await?;
    if !known {
        return refused("That isn't one of this kind's types.");
    }
    sqlx::query!(
        "INSERT INTO workflow_subtype_usage (workflow_id, workflow_kind, subtype)
         VALUES ($1, $2, $3) ON CONFLICT (workflow_id, subtype) DO NOTHING",
        workflow_id,
        v.kind,
        subtype
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Takes a subtype tag off a draft. Returns the draft's new id.
pub async fn untag(db: &mut PgConnection, workflow_id: Uuid, subtype: &str) -> Result<Uuid, Error> {
    replace_draft(
        db,
        workflow_id,
        Without {
            tag: Some(subtype),
            ..Without::default()
        },
    )
    .await
}

/// Freezes a draft and offers it. Older versions of the same workflow are retired, and if one
/// of them was its kind's default, this version takes over.
pub async fn publish(db: &mut PgConnection, workflow_id: Uuid) -> Result<(), Error> {
    let v = draft(&mut *db, workflow_id).await?;
    let check = sqlx::query!(
        r#"SELECT EXISTS (SELECT 1 FROM workflow_state_usage
                           WHERE workflow_id = $1 AND is_initial) AS "has_start!",
                  EXISTS (SELECT 1 FROM workflow_subtypes WHERE kind = $2 AND is_active) AS "has_subtypes!",
                  EXISTS (SELECT 1 FROM workflow_subtype_usage WHERE workflow_id = $1) AS "tagged!""#,
        workflow_id,
        v.kind
    )
    .fetch_one(&mut *db)
    .await?;
    if !check.has_start {
        return refused("Pick the stage new items start in before publishing.");
    }
    if check.has_subtypes && !check.tagged {
        return refused("Tick at least one type this workflow is for before publishing.");
    }
    let was_default = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM workflows
                           WHERE kind = $1 AND lower(name) = lower($2) AND is_default) AS "d!""#,
        v.kind,
        v.name
    )
    .fetch_one(&mut *db)
    .await?;
    sqlx::query!(
        "UPDATE workflows SET is_default = FALSE, archived_at = now()
          WHERE kind = $1 AND lower(name) = lower($2) AND pkid <> $3
            AND published_at IS NOT NULL AND archived_at IS NULL",
        v.kind,
        v.name,
        workflow_id
    )
    .execute(&mut *db)
    .await?;
    sqlx::query!(
        "UPDATE workflows SET published_at = now(), is_default = $2 WHERE pkid = $1",
        workflow_id,
        was_default
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Makes a published version the one offered first for its kind.
pub async fn make_default(db: &mut PgConnection, workflow_id: Uuid) -> Result<(), Error> {
    let v = version(&mut *db, workflow_id).await?;
    if v.status != Status::Published {
        return refused("Only a published, current version can be the default.");
    }
    sqlx::query!(
        "UPDATE workflows SET is_default = FALSE WHERE kind = $1 AND is_default AND pkid <> $2",
        v.kind,
        workflow_id
    )
    .execute(&mut *db)
    .await?;
    sqlx::query!(
        "UPDATE workflows SET is_default = TRUE WHERE pkid = $1",
        workflow_id
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Stops offering a published version for new items; items already on it keep it.
pub async fn retire(db: &mut PgConnection, workflow_id: Uuid) -> Result<(), Error> {
    let v = version(&mut *db, workflow_id).await?;
    if v.status != Status::Published {
        return refused("Only a published, current version can be retired.");
    }
    if v.is_default {
        return refused("This is the default for its kind; make another one the default first.");
    }
    sqlx::query!(
        "UPDATE workflows SET archived_at = now() WHERE pkid = $1",
        workflow_id
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Throws a draft away. It stays on record, out of every list.
pub async fn discard(db: &mut PgConnection, workflow_id: Uuid) -> Result<(), Error> {
    draft(&mut *db, workflow_id).await?;
    sqlx::query!(
        "UPDATE workflows SET archived_at = now() WHERE pkid = $1",
        workflow_id
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Copies a published (or retired) version into a new draft, the next version number, with
/// its stages, steps, deadlines and subtype tags. Returns the draft's id.
pub async fn new_version(db: &mut PgConnection, from: Uuid) -> Result<Uuid, Error> {
    let v = version(&mut *db, from).await?;
    match v.status {
        Status::Published | Status::Retired => {}
        Status::Draft => return refused("This is already a draft; edit it, then publish it."),
        Status::Discarded => return Err(Error::NotFound),
    }
    let row = sqlx::query!(
        r#"SELECT max(version) AS "latest!",
                  max(version) FILTER (WHERE published_at IS NULL) AS "draft?"
             FROM workflows
            WHERE kind = $1 AND lower(name) = lower($2)
              AND (published_at IS NOT NULL OR archived_at IS NULL)"#,
        v.kind,
        v.name
    )
    .fetch_one(&mut *db)
    .await?;
    if let Some(n) = row.draft {
        return refused(format!(
            "Version {n} of this workflow is already a draft; edit that one."
        ));
    }
    copy(db, from, row.latest + 1, Without::default()).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_made_from_labels() {
        assert_eq!(code_from("Colour grading"), "colour_grading");
        assert_eq!(code_from("  Out on a job! "), "out_on_a_job");
        assert_eq!(code_from("2nd pass"), "nd_pass");
        assert_eq!(code_from("Hair & make-up"), "hair_make_up");
        assert_eq!(code_from("¿?"), "");
        assert_eq!(code_from(&"a".repeat(100)).len(), 63);
    }

    #[test]
    fn status_follows_published_and_archived() {
        assert_eq!(Status::of(false, false), Status::Draft);
        assert_eq!(Status::of(true, false), Status::Published);
        assert_eq!(Status::of(true, true), Status::Retired);
        assert_eq!(Status::of(false, true), Status::Discarded);
    }
}
