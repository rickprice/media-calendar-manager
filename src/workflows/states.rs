//! The shared list of workflow states every version picks its stages from. A state's code is
//! made from its first label and never changes, since the app may name it; switching a state off
//! keeps it on the versions that use it but stops it being added to new drafts.

use std::collections::HashMap;

use sqlx::PgConnection;
use uuid::Uuid;

use super::allows;
use crate::{
    access::{Access, Permission, Scope, Screen},
    crud::{
        form::{Field, FieldKind, Input},
        list::{Column, Kind, ListDef},
        write::Need,
        ListResource, Record, Resource,
    },
};

pub struct States;

static COLUMNS: [Column; 4] = [
    Column {
        key: "label",
        label: "Name",
        sql: "s.label",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "code",
        label: "Code",
        sql: "s.code",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "is_active",
        label: "Offered",
        sql: "s.is_active",
        kind: Kind::Bool,
        shown: true,
    },
    Column {
        key: "used_by",
        label: "Used by versions",
        sql:
            "(SELECT count(*) FROM workflow_state_usage u JOIN workflows w ON w.pkid = u.workflow_id
                WHERE u.state_id = s.pkid AND w.archived_at IS NULL)",
        kind: Kind::Int,
        shown: true,
    },
];

static DEF: ListDef = ListDef {
    code: "workflow_states",
    title: "Workflow states",
    from: "workflow_states s",
    id: "s.pkid",
    live: None,
    columns: &COLUMNS,
    sort: &[],
};

static FIELDS: [Field; 2] = [
    Field {
        name: "label",
        label: "Name",
        kind: FieldKind::Text(60),
        required: true,
        help: "Such as Colour grading. Each workflow can call it something else on its own stages.",
    },
    Field {
        name: "is_active",
        label: "Offered for new drafts",
        kind: FieldKind::Bool,
        required: false,
        help: "",
    },
];

fn explain(constraint: &str) -> Option<&'static str> {
    Some(match constraint {
        "workflow_states_code_key" => "There is already a state with that name.",
        "workflow_states_code_check" => "Give the state a name with at least one letter.",
        "workflow_states_label_check" => "Give the state a name.",
        _ => return None,
    })
}

/// The crate's errors as the toolkit's: refusals here only ever come from constraints.
fn plain(err: workflow::Error) -> sqlx::Error {
    match err {
        workflow::Error::Database(err) => err,
        workflow::Error::NotFound | workflow::Error::Refused(_) => sqlx::Error::RowNotFound,
    }
}

impl ListResource for States {
    const PATH: &'static str = "/workflows/states";
    const DEF: &'static ListDef = &DEF;

    fn can_view(access: &Access) -> bool {
        allows(access, Permission::View)
    }

    fn can_insert(access: &Access) -> bool {
        allows(access, Permission::Insert)
    }
}

impl Resource for States {
    const NOUN: &'static str = "workflow state";
    const FIELDS: &'static [Field] = &FIELDS;
    /// States are switched off, not archived.
    const ARCHIVE: Option<&'static str> = None;

    fn need(permission: Permission, _scope: Scope) -> Need {
        Need::Screen(Screen::Workflows, permission, Scope::Company)
    }

    async fn new_values(
        _conn: &mut PgConnection,
        _signed_in: &crate::auth::SignedIn,
    ) -> Result<HashMap<String, String>, sqlx::Error> {
        Ok(HashMap::from([("is_active".into(), "true".into())]))
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let state = workflow::states(conn)
            .await
            .map_err(plain)?
            .into_iter()
            .find(|s| s.pkid == id);
        Ok(state.map(|s| Record {
            title: format!("{} ({})", s.label, s.code),
            values: HashMap::from([
                ("label".into(), s.label),
                ("is_active".into(), s.is_active.to_string()),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        let id = workflow::add_state(&mut *conn, &input.text("label"))
            .await
            .map_err(plain)?;
        if !input.bool("is_active") {
            workflow::update_state(conn, id, &input.text("label"), false)
                .await
                .map_err(plain)?;
        }
        Ok(id)
    }

    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        workflow::update_state(conn, id, &input.text("label"), input.bool("is_active"))
            .await
            .map_err(plain)
    }

    fn explain(constraint: &str) -> Option<&'static str> {
        explain(constraint)
    }
}
