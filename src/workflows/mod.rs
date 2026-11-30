//! The Workflows screen: building, copying and publishing workflow versions, and the shared list
//! of states they are made from. Company-wide: only a company-wide grant reaches it. View sees
//! it; insert starts workflows and new versions and adds states; modify edits drafts, publishes
//! and picks the default; delete retires versions and discards drafts.
//!
//! The workflow crate does the work and keeps the rules; this module checks access, opens the
//! audit transaction and draws the pages.

pub mod states;

use std::collections::HashMap;

use askama::Template;
use axum::{
    extract::{Path, Query, State},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
    Form, Router,
};
use sqlx::PgPool;
use tower_sessions::Session;
use uuid::Uuid;
use workflow::{StageInput, Status};

use crate::{
    access::{Access, Permission, Scope, Screen},
    audit::RequestMeta,
    auth::SignedIn,
    crud::{
        self,
        form::{self, Choice, Field, FieldErrors, FieldKind, FormView},
        list::{Column, Kind as ColumnKind, ListDef},
        write::{self, Need},
        ListResource,
    },
    csrf,
    error::{render, AppError},
    markdown, AppState,
};

pub const PATH: &str = "/workflows";

/// May this person do `permission` on the Workflows screen? It belongs to no calendar.
pub fn allows(access: &Access, permission: Permission) -> bool {
    access.allows(Screen::Workflows, permission, Scope::Company)
}

fn need(permission: Permission) -> Need {
    Need::Screen(Screen::Workflows, permission, Scope::Company)
}

pub fn router() -> Router<AppState> {
    Router::new()
        .merge(crud::list_routes::<Workflows>())
        .route(PATH, post(create))
        .route(&format!("{PATH}/new"), get(new_page))
        .route(&format!("{PATH}/{{id}}"), get(show).post(act))
        .merge(crud::resource_routes::<states::States>())
}

// ===== The list =====

pub struct Workflows;

static COLUMNS: [Column; 8] = [
    Column {
        key: "kind",
        label: "For",
        sql: "k.label",
        kind: ColumnKind::Text,
        shown: true,
    },
    Column {
        key: "name",
        label: "Name",
        sql: "w.name",
        kind: ColumnKind::Text,
        shown: true,
    },
    Column {
        key: "version",
        label: "Version",
        sql: "w.version",
        kind: ColumnKind::Int,
        shown: true,
    },
    Column {
        key: "status",
        label: "Status",
        sql: "CASE WHEN w.published_at IS NULL THEN 'Draft' ELSE 'Published' END",
        kind: ColumnKind::Text,
        shown: true,
    },
    Column {
        key: "is_default",
        label: "Default",
        sql: "w.is_default",
        kind: ColumnKind::Bool,
        shown: true,
    },
    Column {
        key: "stages",
        label: "Stages",
        sql: "(SELECT count(*) FROM workflow_state_usage u WHERE u.workflow_id = w.pkid)",
        kind: ColumnKind::Int,
        shown: true,
    },
    Column {
        key: "published_at",
        label: "Published",
        sql: "w.published_at",
        kind: ColumnKind::Time,
        shown: false,
    },
    Column {
        key: "description",
        label: "Description",
        sql: "w.description",
        kind: ColumnKind::Text,
        shown: false,
    },
];

static DEF: ListDef = ListDef {
    code: "workflows",
    title: "Workflows",
    from: "workflows w JOIN workflow_kinds k ON k.code = w.kind",
    id: "w.pkid",
    live: Some("w.archived_at IS NULL"),
    columns: &COLUMNS,
    sort: &[("kind", false), ("name", false)],
};

impl ListResource for Workflows {
    const PATH: &'static str = PATH;
    const DEF: &'static ListDef = &DEF;

    fn can_view(access: &Access) -> bool {
        allows(access, Permission::View)
    }

    fn can_insert(access: &Access) -> bool {
        allows(access, Permission::Insert)
    }
}

/// Database rules in words, for this screen's forms.
pub fn explain(constraint: &str) -> Option<&'static str> {
    Some(match constraint {
        "workflows_name_check" => "Give the workflow a name of at most 100 characters.",
        "workflows_version_unique" => {
            "There is already a workflow with that name for this kind; make a new version of it instead."
        }
        "workflow_state_usage_order_unique" => {
            "Another stage already has that place in the order; pick another number."
        }
        "workflow_state_usage_label_check" | "workflow_transitions_label_check" => {
            "Leave the name empty to use the usual one, or type one."
        }
        "workflow_transitions_unique" => "That step is already there.",
        "workflows_default_not_archived" => {
            "This is the default for its kind; make another one the default first."
        }
        _ => return None,
    })
}

/// A refusal worded for the person, or None for a real failure.
fn refusal_text(err: &workflow::Error) -> Option<String> {
    match err {
        workflow::Error::Refused(message) => Some(message.clone()),
        workflow::Error::Database(err) => write::refusal_message(err, explain),
        workflow::Error::NotFound => None,
    }
}

// ===== New workflow =====

static NEW_FIELDS: [Field; 3] = [
    Field {
        name: "kind",
        label: "For",
        kind: FieldKind::Choice,
        required: true,
        help: "What kind of thing follows it: videos, segments, assets, gear...",
    },
    Field {
        name: "name",
        label: "Name",
        kind: FieldKind::Text(100),
        required: true,
        help: "Such as Standard, Short or Live stream.",
    },
    Field {
        name: "description",
        label: "Description",
        kind: FieldKind::Markdown,
        required: false,
        help: "What it is for, in Markdown.",
    },
];

#[derive(Template)]
#[template(path = "workflows/new.html")]
struct NewPage {
    form: FormView,
    csrf_token: String,
}

async fn kind_choices(pool: &PgPool) -> Result<Vec<workflow::Lookup>, AppError> {
    let mut conn = pool.acquire().await?;
    Ok(workflow::kinds(&mut conn).await?)
}

fn choices_of(kinds: &[workflow::Lookup]) -> HashMap<&'static str, Vec<Choice>> {
    HashMap::from([(
        "kind",
        kinds
            .iter()
            .map(|k| Choice {
                value: k.pkid.to_string(),
                label: k.label.clone(),
            })
            .collect(),
    )])
}

async fn new_page(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
) -> Result<Response, AppError> {
    if !allows(&signed_in.access, Permission::Insert) {
        return Err(AppError::Forbidden);
    }
    let kinds = kind_choices(&state.pool).await?;
    let csrf_token = csrf::token(&session).await?;
    render(NewPage {
        form: form::view(
            &NEW_FIELDS,
            &HashMap::new(),
            &FieldErrors::new(),
            &choices_of(&kinds),
            PATH.to_string(),
            "Start the draft",
            &csrf_token,
            None,
        ),
        csrf_token,
    })
}

async fn create(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Form(raw): Form<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let token = raw.get("csrf_token").cloned().unwrap_or_default();
    let mut tx = write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        &token,
        need(Permission::Insert),
    )
    .await?;
    let kinds = kind_choices(&state.pool).await?;
    let choices = choices_of(&kinds);
    let input = {
        let mut conn = state.pool.acquire().await?;
        form::read(
            &mut conn,
            &signed_in.user.time_zone,
            &NEW_FIELDS,
            &raw,
            &choices,
        )
        .await?
    };
    let again = |errors: FieldErrors, message: Option<String>| {
        let mut form = form::view(
            &NEW_FIELDS,
            &raw,
            &errors,
            &choices,
            PATH.to_string(),
            "Start the draft",
            &token,
            None,
        );
        form.error = message;
        render(NewPage {
            form,
            csrf_token: token.clone(),
        })
    };
    let input = match input {
        Ok(input) => input,
        Err(errors) => return again(errors, None),
    };
    let kind = kinds
        .iter()
        .find(|k| Some(k.pkid) == input.id("kind"))
        .ok_or(AppError::BadRequest)?;
    let result = async {
        let id = workflow::create(
            &mut tx,
            &kind.code,
            &input.text("name"),
            &input.text("description"),
        )
        .await?;
        tx.commit().await?;
        Ok::<_, workflow::Error>(id)
    }
    .await;
    match result {
        Ok(id) => Ok(Redirect::to(&format!("{PATH}/{id}?notice=created")).into_response()),
        Err(err) => match refusal_text(&err) {
            Some(message) => again(FieldErrors::new(), Some(message)),
            None => Err(err.into()),
        },
    }
}

// ===== One version =====

struct StageRow {
    state_id: Uuid,
    label: String,
    own_label: String,
    code: String,
    sort_order: i32,
    is_initial: bool,
    due: String,
}

struct StepRow {
    pkid: Uuid,
    from_label: String,
    to_label: String,
    label: String,
}

struct TypeRow {
    code: String,
    label: String,
    tagged: bool,
}

struct VersionRow {
    pkid: Uuid,
    version: i32,
    status: &'static str,
    is_default: bool,
    /// Retired and discarded versions have no page of their own.
    linked: bool,
    current: bool,
}

#[derive(Template)]
#[template(path = "workflows/workflow.html")]
struct WorkflowPage {
    title: String,
    id: Uuid,
    kind_label: String,
    status: &'static str,
    is_draft: bool,
    is_default: bool,
    description: String,
    description_html: String,
    diagram_html: String,
    has_diagram: bool,
    stages: Vec<StageRow>,
    steps: Vec<StepRow>,
    addable: Vec<(Uuid, String)>,
    next_order: i32,
    types: Vec<TypeRow>,
    versions: Vec<VersionRow>,
    can_insert: bool,
    can_modify: bool,
    can_delete: bool,
    notice: Option<&'static str>,
    error: Option<String>,
    csrf_token: String,
}

/// A Mermaid state diagram of the stages and steps. Labels keep only plain characters, so
/// nothing typed can change the diagram's shape; the shared Markdown helper draws it.
fn diagram(stages: &[workflow::Stage], steps: &[workflow::Transition]) -> String {
    fn plain(text: &str) -> String {
        let kept: String = text
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || matches!(c, ' ' | '-' | ',' | '.' | '\'') {
                    c
                } else {
                    ' '
                }
            })
            .collect();
        kept.split_whitespace().collect::<Vec<_>>().join(" ")
    }
    if stages.is_empty() {
        return String::new();
    }
    let index: HashMap<Uuid, usize> = stages
        .iter()
        .enumerate()
        .map(|(i, s)| (s.state_id, i))
        .collect();
    let mut out = String::from("```mermaid\nstateDiagram-v2\n");
    for (i, s) in stages.iter().enumerate() {
        out.push_str(&format!("    s{i} : {}\n", plain(&s.label)));
        if s.is_initial {
            out.push_str(&format!("    [*] --> s{i}\n"));
        }
    }
    for t in steps {
        if let (Some(a), Some(b)) = (index.get(&t.from_state_id), index.get(&t.to_state_id)) {
            match t.label.as_deref().map(plain).filter(|l| !l.is_empty()) {
                Some(label) => out.push_str(&format!("    s{a} --> s{b} : {label}\n")),
                None => out.push_str(&format!("    s{a} --> s{b}\n")),
            }
        }
    }
    out.push_str("```\n");
    out
}

/// Draws a version's page, with a notice on top or an error over the forms. Retired and
/// discarded versions are archived, so normal pages don't show them.
async fn page(
    pool: &PgPool,
    signed_in: &SignedIn,
    csrf_token: &str,
    id: Uuid,
    notice: Option<&'static str>,
    error: Option<String>,
) -> Result<Response, AppError> {
    if !allows(&signed_in.access, Permission::View) {
        return Err(AppError::Forbidden);
    }
    let mut conn = pool.acquire().await?;
    let v = workflow::version(&mut conn, id).await?;
    if !matches!(v.status, Status::Draft | Status::Published) {
        return Err(AppError::NotFound);
    }
    let stages = workflow::stages(&mut conn, id).await?;
    let steps = workflow::transitions(&mut conn, id).await?;
    let all_states = workflow::states(&mut conn).await?;
    let subtypes = workflow::subtypes_for(&mut conn, id).await?;
    let tags = workflow::tags(&mut conn, id).await?;
    let others = workflow::versions_like(&mut conn, id).await?;
    drop(conn);

    let is_draft = v.status == Status::Draft;
    let rendered_diagram = markdown::markdown(&diagram(&stages, &steps), None);
    let access = &signed_in.access;
    render(WorkflowPage {
        title: format!("{} v{}", v.name, v.version),
        id,
        kind_label: v.kind_label,
        status: v.status.label(),
        is_draft,
        is_default: v.is_default,
        description_html: markdown::markdown(&v.description, None).html,
        description: v.description,
        has_diagram: rendered_diagram.has_diagram,
        diagram_html: rendered_diagram.html,
        addable: all_states
            .iter()
            .filter(|s| s.is_active && !stages.iter().any(|st| st.state_id == s.pkid))
            .map(|s| (s.pkid, s.label.clone()))
            .collect(),
        next_order: stages.iter().map(|s| s.sort_order).max().unwrap_or(0) + 10,
        stages: stages
            .iter()
            .map(|s| StageRow {
                state_id: s.state_id,
                label: s.label.clone(),
                own_label: s.own_label.clone().unwrap_or_default(),
                code: s.code.clone(),
                sort_order: s.sort_order,
                is_initial: s.is_initial,
                due: s.due_before_text.clone().unwrap_or_default(),
            })
            .collect(),
        steps: steps
            .into_iter()
            .map(|t| StepRow {
                pkid: t.pkid,
                from_label: t.from_label,
                to_label: t.to_label,
                label: t.label.unwrap_or_default(),
            })
            .collect(),
        types: subtypes
            .into_iter()
            .map(|s| TypeRow {
                tagged: tags.contains(&s.code),
                code: s.code,
                label: s.label,
            })
            .collect(),
        versions: others
            .into_iter()
            .map(|o| VersionRow {
                pkid: o.pkid,
                version: o.version,
                status: o.status.label(),
                is_default: o.is_default,
                linked: matches!(o.status, Status::Draft | Status::Published),
                current: o.pkid == id,
            })
            .collect(),
        can_insert: allows(access, Permission::Insert),
        can_modify: allows(access, Permission::Modify),
        can_delete: allows(access, Permission::Delete),
        notice,
        error,
        csrf_token: csrf_token.to_string(),
    })
}

#[derive(Debug, serde::Deserialize)]
struct NoticeQuery {
    notice: Option<String>,
}

fn notice_for(code: Option<&str>) -> Option<&'static str> {
    match code? {
        "created" => Some("Draft started. Add its stages and steps, then publish it."),
        "saved" => Some("Saved."),
        "published" => Some("Published. It is now offered for new items."),
        "new_version" => Some("A new draft version, copied from the last one."),
        "retired" => Some("Retired."),
        "discarded" => Some("Draft discarded."),
        _ => None,
    }
}

async fn show(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    Path(id): Path<Uuid>,
    Query(query): Query<NoticeQuery>,
) -> Result<Response, AppError> {
    let csrf_token = csrf::token(&session).await?;
    page(
        &state.pool,
        &signed_in,
        &csrf_token,
        id,
        notice_for(query.notice.as_deref()),
        None,
    )
    .await
}

/// What a button on the page asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Describe,
    SetStage,
    RemoveStage,
    AddStep,
    RemoveStep,
    SetTypes,
    Publish,
    MakeDefault,
    NewVersion,
    Retire,
    Discard,
}

impl Action {
    fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "describe" => Action::Describe,
            "set_stage" => Action::SetStage,
            "remove_stage" => Action::RemoveStage,
            "add_step" => Action::AddStep,
            "remove_step" => Action::RemoveStep,
            "set_types" => Action::SetTypes,
            "publish" => Action::Publish,
            "make_default" => Action::MakeDefault,
            "new_version" => Action::NewVersion,
            "retire" => Action::Retire,
            "discard" => Action::Discard,
            _ => return None,
        })
    }

    /// The permission each needs on the Workflows screen.
    fn permission(self) -> Permission {
        match self {
            Action::NewVersion => Permission::Insert,
            Action::Retire | Action::Discard => Permission::Delete,
            _ => Permission::Modify,
        }
    }
}

/// Where to go after an action that worked.
enum Done {
    /// Back to this version's page (or the draft's new copy), with a notice.
    Page(Uuid, &'static str),
    /// Back to the list.
    List(&'static str),
}

fn uuid_field(raw: &HashMap<String, String>, name: &str) -> Result<Uuid, AppError> {
    raw.get(name)
        .and_then(|v| Uuid::parse_str(v.trim()).ok())
        .ok_or(AppError::BadRequest)
}

fn text_field<'a>(raw: &'a HashMap<String, String>, name: &str) -> Option<&'a str> {
    raw.get(name).map(|v| v.trim()).filter(|v| !v.is_empty())
}

/// Every button on a version's page posts here with an `action`.
async fn act(
    State(state): State<AppState>,
    signed_in: SignedIn,
    session: Session,
    meta: RequestMeta,
    Path(id): Path<Uuid>,
    Form(raw): Form<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let token = raw.get("csrf_token").cloned().unwrap_or_default();
    let action = raw
        .get("action")
        .and_then(|a| Action::parse(a))
        .ok_or(AppError::BadRequest)?;
    let mut tx = write::begin(
        &state.pool,
        &signed_in,
        &session,
        &meta,
        &token,
        need(action.permission()),
    )
    .await?;

    // Read the form before touching the database, so a malformed post changes nothing.
    let stage_input = if action == Action::SetStage {
        let order = text_field(&raw, "sort_order")
            .and_then(|o| o.parse::<i32>().ok())
            .filter(|o| (0..=100_000).contains(o));
        let Some(sort_order) = order else {
            return page(
                &state.pool,
                &signed_in,
                &token,
                id,
                None,
                Some("Give the stage's place in the order as a whole number.".into()),
            )
            .await;
        };
        Some(StageInput {
            state_id: uuid_field(&raw, "state_id")?,
            label: text_field(&raw, "label").map(str::to_string),
            sort_order,
            is_initial: raw.contains_key("is_initial"),
            due_before: text_field(&raw, "due_before").map(str::to_string),
        })
    } else {
        None
    };

    let result: Result<Done, workflow::Error> = async {
        let done = match action {
            Action::Describe => {
                let text = raw
                    .get("description")
                    .map(|d| d.replace("\r\n", "\n"))
                    .unwrap_or_default();
                workflow::describe(&mut tx, id, &text).await?;
                Done::Page(id, "saved")
            }
            Action::SetStage => {
                let input = stage_input.as_ref().ok_or(workflow::Error::NotFound)?;
                workflow::set_stage(&mut tx, id, input).await?;
                Done::Page(id, "saved")
            }
            Action::RemoveStage => {
                let state_id =
                    uuid_field(&raw, "state_id").map_err(|_| workflow::Error::NotFound)?;
                Done::Page(
                    workflow::remove_stage(&mut tx, id, state_id).await?,
                    "saved",
                )
            }
            Action::AddStep => {
                let from =
                    uuid_field(&raw, "from_state_id").map_err(|_| workflow::Error::NotFound)?;
                let to = uuid_field(&raw, "to_state_id").map_err(|_| workflow::Error::NotFound)?;
                workflow::add_step(&mut tx, id, from, to, text_field(&raw, "label")).await?;
                Done::Page(id, "saved")
            }
            Action::RemoveStep => {
                let step = uuid_field(&raw, "step_id").map_err(|_| workflow::Error::NotFound)?;
                Done::Page(workflow::remove_step(&mut tx, id, step).await?, "saved")
            }
            Action::SetTypes => {
                let tagged = workflow::tags(&mut tx, id).await?;
                let mut current = id;
                for subtype in workflow::subtypes_for(&mut tx, id).await? {
                    let wanted = raw.contains_key(&format!("type_{}", subtype.code));
                    let has = tagged.contains(&subtype.code);
                    if wanted && !has {
                        workflow::tag(&mut tx, current, &subtype.code).await?;
                    } else if has && !wanted {
                        current = workflow::untag(&mut tx, current, &subtype.code).await?;
                    }
                }
                Done::Page(current, "saved")
            }
            Action::Publish => {
                workflow::publish(&mut tx, id).await?;
                Done::Page(id, "published")
            }
            Action::MakeDefault => {
                workflow::make_default(&mut tx, id).await?;
                Done::Page(id, "saved")
            }
            Action::NewVersion => {
                Done::Page(workflow::new_version(&mut tx, id).await?, "new_version")
            }
            Action::Retire => {
                workflow::retire(&mut tx, id).await?;
                Done::List("retired")
            }
            Action::Discard => {
                workflow::discard(&mut tx, id).await?;
                Done::List("discarded")
            }
        };
        tx.commit().await?;
        Ok(done)
    }
    .await;

    match result {
        Ok(Done::Page(to, notice)) => {
            Ok(Redirect::to(&format!("{PATH}/{to}?notice={notice}")).into_response())
        }
        Ok(Done::List(notice)) => {
            Ok(Redirect::to(&format!("{PATH}?notice={notice}")).into_response())
        }
        Err(err) => match refusal_text(&err) {
            Some(message) => page(&state.pool, &signed_in, &token, id, None, Some(message)).await,
            None => Err(err.into()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stage(code: &str, label: &str, initial: bool) -> workflow::Stage {
        workflow::Stage {
            state_id: Uuid::new_v4(),
            code: code.into(),
            label: label.into(),
            own_label: None,
            sort_order: 0,
            is_initial: initial,
            due_before: None,
            due_before_text: None,
        }
    }

    #[test]
    fn the_diagram_shows_stages_steps_and_the_start() {
        let a = stage("pitch", "Pitch", true);
        let b = stage("ready", "Ready", false);
        let step = workflow::Transition {
            pkid: Uuid::new_v4(),
            from_state_id: a.state_id,
            to_state_id: b.state_id,
            from_label: "Pitch".into(),
            to_label: "Ready".into(),
            label: Some("Green-light".into()),
            sort_order: 10,
        };
        let text = diagram(&[a, b], &[step]);
        assert!(text.starts_with("```mermaid\nstateDiagram-v2\n"));
        assert!(text.contains("[*] --> s0"));
        assert!(text.contains("s0 --> s1 : Green-light"));
        assert!(diagram(&[], &[]).is_empty());
    }

    #[test]
    fn typed_labels_cannot_change_the_diagram() {
        let a = stage("x", "Bad : label\n s9 --> s0 ```", true);
        let text = diagram(&[a], &[]);
        assert!(text.contains("s0 : Bad label s9 -- s0\n"), "{text}");
        assert_eq!(text.matches("```").count(), 2);
    }

    #[test]
    fn actions_need_the_right_permission() {
        assert_eq!(
            Action::parse("publish").map(Action::permission),
            Some(Permission::Modify)
        );
        assert_eq!(
            Action::parse("new_version").map(Action::permission),
            Some(Permission::Insert)
        );
        assert_eq!(
            Action::parse("discard").map(Action::permission),
            Some(Permission::Delete)
        );
        assert_eq!(
            Action::parse("retire").map(Action::permission),
            Some(Permission::Delete)
        );
        assert_eq!(Action::parse("drop table"), None);
    }
}
