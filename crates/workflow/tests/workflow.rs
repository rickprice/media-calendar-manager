//! The workflow crate on its own, with test kinds and test tables made here: the attach check,
//! the step trigger, frozen versions, drafts, subtypes and the API. No app table is involved.
//!
//! The tables these tests make exist only at run time, so they use unchecked `sqlx::query`.

use sqlx::{PgConnection, PgPool, Postgres, Row, Transaction};
use uuid::Uuid;
use workflow::{At, Error, Kind, StageInput, Status, Tracked};

const WIDGET: Kind = Kind("widget");
const GADGET: Kind = Kind("gadget");

struct Widget;
impl Tracked for Widget {
    const KIND: Kind = WIDGET;
}

/// A transaction with the audit settings the app's triggers insist on.
async fn tx(pool: &PgPool) -> Transaction<'static, Postgres> {
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SELECT set_config('app.request_id', gen_random_uuid()::text, true)")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx
}

async fn state(db: &mut PgConnection, code: &str) -> Uuid {
    sqlx::query_scalar("SELECT pkid FROM workflow_states WHERE code = $1")
        .bind(code)
        .fetch_one(db)
        .await
        .unwrap()
}

fn stage(state_id: Uuid, order: i32, initial: bool) -> StageInput {
    StageInput {
        state_id,
        label: None,
        sort_order: order,
        is_initial: initial,
        due_before: None,
    }
}

/// The message of a database refusal.
fn db_message<T: std::fmt::Debug>(result: Result<T, sqlx::Error>) -> String {
    match result {
        Err(sqlx::Error::Database(err)) => err.message().to_string(),
        other => panic!("expected the database to refuse, got {other:?}"),
    }
}

fn refusal<T: std::fmt::Debug>(result: Result<T, Error>) -> String {
    match result {
        Err(Error::Refused(message)) => message,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

/// The widget kind and its table, attached.
async fn widget_kind(db: &mut PgConnection) {
    sqlx::query(
        "INSERT INTO workflow_kinds (code, label, sort_order) VALUES ('widget', 'Widget', 900)",
    )
    .execute(&mut *db)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TABLE widgets (
             pkid          UUID PRIMARY KEY DEFAULT gen_random_uuid(),
             workflow_id   UUID NOT NULL REFERENCES workflows(pkid),
             workflow_kind TEXT NOT NULL DEFAULT 'widget' CHECK (workflow_kind = 'widget'),
             state_id      UUID NOT NULL REFERENCES workflow_states(pkid),
             archived_at   TIMESTAMPTZ,
             name          TEXT NOT NULL,
             FOREIGN KEY (workflow_id, workflow_kind) REFERENCES workflows (pkid, kind),
             FOREIGN KEY (workflow_id, state_id) REFERENCES workflow_state_usage (workflow_id, state_id)
         )",
    )
    .execute(&mut *db)
    .await
    .unwrap();
    sqlx::query("SELECT workflow_attach('widgets', 'widget')")
        .execute(&mut *db)
        .await
        .unwrap();
    sqlx::query("SELECT audit_attach('widgets')")
        .execute(&mut *db)
        .await
        .unwrap();
}

/// A widget workflow: planned -> in_progress -> ready, and planned -> not_needed. Published
/// unless `draft`.
async fn widget_flow(db: &mut PgConnection, name: &str, draft: bool) -> Uuid {
    let id = workflow::create(&mut *db, WIDGET.code(), name, "")
        .await
        .unwrap();
    let planned = state(db, "planned").await;
    let doing = state(db, "in_progress").await;
    let ready = state(db, "ready").await;
    let dropped = state(db, "not_needed").await;
    workflow::set_stage(db, id, &stage(planned, 10, true))
        .await
        .unwrap();
    workflow::set_stage(db, id, &stage(doing, 20, false))
        .await
        .unwrap();
    workflow::set_stage(db, id, &stage(ready, 30, false))
        .await
        .unwrap();
    workflow::set_stage(db, id, &stage(dropped, 40, false))
        .await
        .unwrap();
    workflow::add_step(db, id, planned, doing, Some("Start"))
        .await
        .unwrap();
    workflow::add_step(db, id, doing, ready, None)
        .await
        .unwrap();
    workflow::add_step(db, id, planned, dropped, Some("Drop"))
        .await
        .unwrap();
    if !draft {
        workflow::publish(db, id).await.unwrap();
    }
    id
}

async fn add_widget(db: &mut PgConnection, at: At) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO widgets (workflow_id, state_id, name) VALUES ($1, $2, 'w') RETURNING pkid",
    )
    .bind(at.workflow_id)
    .bind(at.state_id)
    .fetch_one(db)
    .await
}

async fn move_widget(db: &mut PgConnection, id: Uuid, to: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE widgets SET state_id = $2 WHERE pkid = $1")
        .bind(id)
        .bind(to)
        .execute(db)
        .await
        .map(|_| ())
}

// ===== workflow_attach =====

#[sqlx::test(migrations = "../../migrations")]
async fn attach_refuses_a_table_without_the_base(pool: PgPool) {
    let mut db = tx(&pool).await;
    widget_kind(&mut db).await;
    for (name, ddl) in [
        ("no state key",
         "CREATE TABLE t1 (pkid UUID PRIMARY KEY, workflow_id UUID NOT NULL REFERENCES workflows(pkid),
            workflow_kind TEXT NOT NULL CHECK (workflow_kind = 'widget'), state_id UUID NOT NULL,
            archived_at TIMESTAMPTZ,
            FOREIGN KEY (workflow_id, workflow_kind) REFERENCES workflows (pkid, kind))"),
        ("wrong kind check",
         "CREATE TABLE t2 (pkid UUID PRIMARY KEY, workflow_id UUID NOT NULL REFERENCES workflows(pkid),
            workflow_kind TEXT NOT NULL CHECK (workflow_kind = 'video'), state_id UUID NOT NULL,
            archived_at TIMESTAMPTZ,
            FOREIGN KEY (workflow_id, workflow_kind) REFERENCES workflows (pkid, kind),
            FOREIGN KEY (workflow_id, state_id) REFERENCES workflow_state_usage (workflow_id, state_id))"),
        ("no archived_at",
         "CREATE TABLE t3 (pkid UUID PRIMARY KEY, workflow_id UUID NOT NULL REFERENCES workflows(pkid),
            workflow_kind TEXT NOT NULL CHECK (workflow_kind = 'widget'), state_id UUID NOT NULL,
            FOREIGN KEY (workflow_id, workflow_kind) REFERENCES workflows (pkid, kind),
            FOREIGN KEY (workflow_id, state_id) REFERENCES workflow_state_usage (workflow_id, state_id))"),
        ("state may be null",
         "CREATE TABLE t4 (pkid UUID PRIMARY KEY, workflow_id UUID NOT NULL REFERENCES workflows(pkid),
            workflow_kind TEXT NOT NULL CHECK (workflow_kind = 'widget'), state_id UUID,
            archived_at TIMESTAMPTZ,
            FOREIGN KEY (workflow_id, workflow_kind) REFERENCES workflows (pkid, kind),
            FOREIGN KEY (workflow_id, state_id) REFERENCES workflow_state_usage (workflow_id, state_id))"),
    ] {
        sqlx::query(ddl).execute(&mut *db).await.unwrap();
        let table = ddl.split_whitespace().nth(2).unwrap();
        sqlx::query("SAVEPOINT s").execute(&mut *db).await.unwrap();
        let msg = db_message(
            sqlx::query(sqlx::AssertSqlSafe(format!("SELECT workflow_attach('{table}', 'widget')")))
                .execute(&mut *db)
                .await,
        );
        assert!(msg.contains("lacks the base workflow columns"), "{name}: {msg}");
        sqlx::query("ROLLBACK TO SAVEPOINT s").execute(&mut *db).await.unwrap();
    }
    let msg = db_message(
        sqlx::query("SELECT workflow_attach('widgets', 'nonsense')")
            .execute(&mut *db)
            .await,
    );
    assert!(msg.contains("no workflow kind"), "{msg}");
}

#[sqlx::test(migrations = "../../migrations")]
async fn attach_insists_on_the_subtype_key_when_the_kind_has_subtypes(pool: PgPool) {
    let mut db = tx(&pool).await;
    sqlx::raw_sql(
        "INSERT INTO workflow_kinds (code, label, sort_order) VALUES ('gadget', 'Gadget', 910);
         INSERT INTO workflow_subtypes (kind, code, label, sort_order) VALUES ('gadget', 'small', 'Small', 10);",
    )
    .execute(&mut *db)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TABLE plain_gadgets (
             pkid UUID PRIMARY KEY DEFAULT gen_random_uuid(),
             workflow_id UUID NOT NULL REFERENCES workflows(pkid),
             workflow_kind TEXT NOT NULL DEFAULT 'gadget' CHECK (workflow_kind = 'gadget'),
             state_id UUID NOT NULL REFERENCES workflow_states(pkid),
             archived_at TIMESTAMPTZ,
             FOREIGN KEY (workflow_id, workflow_kind) REFERENCES workflows (pkid, kind),
             FOREIGN KEY (workflow_id, state_id) REFERENCES workflow_state_usage (workflow_id, state_id))",
    )
    .execute(&mut *db)
    .await
    .unwrap();
    sqlx::query("SAVEPOINT s").execute(&mut *db).await.unwrap();
    let msg = db_message(
        sqlx::query("SELECT workflow_attach('plain_gadgets', 'gadget')")
            .execute(&mut *db)
            .await,
    );
    assert!(msg.contains("lacks workflow_subtype"), "{msg}");
    sqlx::query("ROLLBACK TO SAVEPOINT s")
        .execute(&mut *db)
        .await
        .unwrap();

    gadget_table(&mut db).await;
}

/// The gadget kind (with subtypes small and large) and its table, attached.
async fn gadget_table(db: &mut PgConnection) {
    sqlx::query(
        "CREATE TABLE gadgets (
             pkid UUID PRIMARY KEY DEFAULT gen_random_uuid(),
             workflow_id UUID NOT NULL REFERENCES workflows(pkid),
             workflow_kind TEXT NOT NULL DEFAULT 'gadget' CHECK (workflow_kind = 'gadget'),
             state_id UUID NOT NULL REFERENCES workflow_states(pkid),
             archived_at TIMESTAMPTZ,
             workflow_subtype TEXT NOT NULL,
             FOREIGN KEY (workflow_id, workflow_kind) REFERENCES workflows (pkid, kind),
             FOREIGN KEY (workflow_id, state_id) REFERENCES workflow_state_usage (workflow_id, state_id),
             FOREIGN KEY (workflow_id, workflow_subtype) REFERENCES workflow_subtype_usage (workflow_id, subtype))",
    )
    .execute(&mut *db)
    .await
    .unwrap();
    sqlx::query("SELECT workflow_attach('gadgets', 'gadget')")
        .execute(&mut *db)
        .await
        .unwrap();
}

// ===== The step trigger =====

#[sqlx::test(migrations = "../../migrations")]
async fn a_new_item_starts_in_the_first_stage_of_a_published_version(pool: PgPool) {
    let mut db = tx(&pool).await;
    widget_kind(&mut db).await;
    let live = widget_flow(&mut db, "Standard", false).await;
    let draft = widget_flow(&mut db, "Rough", true).await;
    let planned = state(&mut db, "planned").await;
    let ready = state(&mut db, "ready").await;

    let at = workflow::start(&mut db, &Widget::KIND, None, None)
        .await
        .unwrap();
    assert_eq!(
        at,
        At {
            workflow_id: live,
            state_id: planned
        }
    );
    add_widget(&mut db, at).await.unwrap();

    for (what, at) in [
        (
            "not the start",
            At {
                workflow_id: live,
                state_id: ready,
            },
        ),
        (
            "a draft",
            At {
                workflow_id: draft,
                state_id: planned,
            },
        ),
    ] {
        sqlx::query("SAVEPOINT s").execute(&mut *db).await.unwrap();
        let msg = db_message(add_widget(&mut db, at).await);
        assert!(
            msg.contains("must use a published workflow"),
            "{what}: {msg}"
        );
        sqlx::query("ROLLBACK TO SAVEPOINT s")
            .execute(&mut *db)
            .await
            .unwrap();
    }

    // A retired version takes no new items, but keeps the ones it has.
    let other = widget_flow(&mut db, "Other", false).await;
    let kept = add_widget(
        &mut db,
        At {
            workflow_id: other,
            state_id: planned,
        },
    )
    .await
    .unwrap();
    workflow::retire(&mut db, other).await.unwrap();
    sqlx::query("SAVEPOINT s").execute(&mut *db).await.unwrap();
    let msg = db_message(
        add_widget(
            &mut db,
            At {
                workflow_id: other,
                state_id: planned,
            },
        )
        .await,
    );
    assert!(msg.contains("must use a published workflow"), "{msg}");
    sqlx::query("ROLLBACK TO SAVEPOINT s")
        .execute(&mut *db)
        .await
        .unwrap();
    let doing = state(&mut db, "in_progress").await;
    move_widget(&mut db, kept, doing).await.unwrap();
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_state_change_must_be_a_listed_step(pool: PgPool) {
    let mut db = tx(&pool).await;
    widget_kind(&mut db).await;
    let flow = widget_flow(&mut db, "Standard", false).await;
    let [planned, doing, ready] = [
        state(&mut db, "planned").await,
        state(&mut db, "in_progress").await,
        state(&mut db, "ready").await,
    ];
    let at = At {
        workflow_id: flow,
        state_id: planned,
    };
    let id = add_widget(&mut db, at).await.unwrap();

    let steps = workflow::steps_from(&mut db, &at).await.unwrap();
    let labels: Vec<_> = steps
        .iter()
        .map(|s| (s.code.as_str(), s.label.as_str()))
        .collect();
    assert_eq!(labels, [("in_progress", "Start"), ("not_needed", "Drop")]);

    assert!(refusal(workflow::check_step(&mut db, &at, ready).await).contains("isn't allowed"));
    sqlx::query("SAVEPOINT s").execute(&mut *db).await.unwrap();
    let msg = db_message(move_widget(&mut db, id, ready).await);
    assert!(msg.contains("cannot move from its current stage"), "{msg}");
    sqlx::query("ROLLBACK TO SAVEPOINT s")
        .execute(&mut *db)
        .await
        .unwrap();

    workflow::check_step(&mut db, &at, doing).await.unwrap();
    move_widget(&mut db, id, doing).await.unwrap();
    let at = At {
        workflow_id: flow,
        state_id: doing,
    };
    // A step without its own label is named after the stage it leads to.
    let steps = workflow::steps_from(&mut db, &at).await.unwrap();
    assert_eq!(steps[0].label, "Ready");
    move_widget(&mut db, id, ready).await.unwrap();
    // Changing anything else leaves the trigger out of it.
    sqlx::query("UPDATE widgets SET name = 'renamed' WHERE pkid = $1")
        .bind(id)
        .execute(&mut *db)
        .await
        .unwrap();
}

#[sqlx::test(migrations = "../../migrations")]
async fn an_item_moves_to_another_version_keeping_its_stage(pool: PgPool) {
    let mut db = tx(&pool).await;
    widget_kind(&mut db).await;
    let v1 = widget_flow(&mut db, "Standard", false).await;
    let [planned, doing] = [
        state(&mut db, "planned").await,
        state(&mut db, "in_progress").await,
    ];
    let id = add_widget(
        &mut db,
        At {
            workflow_id: v1,
            state_id: planned,
        },
    )
    .await
    .unwrap();
    let v2 = workflow::new_version(&mut db, v1).await.unwrap();

    // Not to a draft.
    let at = At {
        workflow_id: v1,
        state_id: planned,
    };
    assert!(refusal(workflow::check_move(&mut db, &at, v2).await).contains("published"));
    sqlx::query("SAVEPOINT s").execute(&mut *db).await.unwrap();
    let msg = db_message(
        sqlx::query("UPDATE widgets SET workflow_id = $2 WHERE pkid = $1")
            .bind(id)
            .bind(v2)
            .execute(&mut *db)
            .await,
    );
    assert!(msg.contains("only move to a published workflow"), "{msg}");
    sqlx::query("ROLLBACK TO SAVEPOINT s")
        .execute(&mut *db)
        .await
        .unwrap();

    workflow::publish(&mut db, v2).await.unwrap();
    workflow::check_move(&mut db, &at, v2).await.unwrap();
    // Not while changing stage in the same breath.
    sqlx::query("SAVEPOINT s").execute(&mut *db).await.unwrap();
    let msg = db_message(
        sqlx::query("UPDATE widgets SET workflow_id = $2, state_id = $3 WHERE pkid = $1")
            .bind(id)
            .bind(v2)
            .bind(doing)
            .execute(&mut *db)
            .await,
    );
    assert!(msg.contains("keeping its stage"), "{msg}");
    sqlx::query("ROLLBACK TO SAVEPOINT s")
        .execute(&mut *db)
        .await
        .unwrap();

    sqlx::query("UPDATE widgets SET workflow_id = $2 WHERE pkid = $1")
        .bind(id)
        .bind(v2)
        .execute(&mut *db)
        .await
        .unwrap();
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_video_workflow_cannot_run_a_widget(pool: PgPool) {
    let mut db = tx(&pool).await;
    widget_kind(&mut db).await;
    let video = workflow::start(&mut db, &Kind("video"), None, None)
        .await
        .unwrap();
    let msg = db_message(add_widget(&mut db, video).await);
    assert!(msg.contains("foreign key"), "{msg}");
}

// ===== Frozen versions =====

#[sqlx::test(migrations = "../../migrations")]
async fn a_published_version_is_frozen(pool: PgPool) {
    let mut db = tx(&pool).await;
    widget_kind(&mut db).await;
    let flow = widget_flow(&mut db, "Standard", false).await;
    let [planned, ready, approved] = [
        state(&mut db, "planned").await,
        state(&mut db, "ready").await,
        state(&mut db, "approved").await,
    ];

    // The API says so in words.
    let msg = refusal(workflow::set_stage(&mut db, flow, &stage(approved, 50, false)).await);
    assert!(msg.contains("published"), "{msg}");
    let msg = refusal(workflow::add_step(&mut db, flow, ready, planned, None).await);
    assert!(msg.contains("published"), "{msg}");
    assert!(refusal(workflow::remove_stage(&mut db, flow, ready).await).contains("published"));

    // And the database refuses anything that goes round it.
    let flow_s = flow.to_string();
    for sql in [
        format!("INSERT INTO workflow_state_usage (workflow_id, state_id, sort_order) VALUES ('{flow_s}', '{approved}', 50)"),
        format!("UPDATE workflow_state_usage SET due_before = '1 day' WHERE workflow_id = '{flow_s}'"),
        format!("UPDATE workflow_state_usage SET is_initial = FALSE WHERE workflow_id = '{flow_s}'"),
        format!("INSERT INTO workflow_transitions (workflow_id, from_state_id, to_state_id, sort_order) VALUES ('{flow_s}', '{ready}', '{planned}', 99)"),
        format!("UPDATE workflow_transitions SET label = 'Go' WHERE workflow_id = '{flow_s}'"),
        format!("UPDATE workflows SET name = 'Renamed' WHERE pkid = '{flow_s}'"),
        format!("UPDATE workflows SET published_at = NULL WHERE pkid = '{flow_s}'"),
        format!("UPDATE workflows SET version = 7 WHERE pkid = '{flow_s}'"),
    ] {
        sqlx::query("SAVEPOINT s").execute(&mut *db).await.unwrap();
        let msg = db_message(sqlx::query(sqlx::AssertSqlSafe(sql.clone())).execute(&mut *db).await);
        assert!(msg.contains("published"), "{sql}: {msg}");
        sqlx::query("ROLLBACK TO SAVEPOINT s").execute(&mut *db).await.unwrap();
    }

    // What a published version says about itself may still change.
    workflow::describe(&mut db, flow, "For every widget.")
        .await
        .unwrap();
    assert_eq!(
        workflow::version(&mut db, flow).await.unwrap().description,
        "For every widget."
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn publishing_needs_a_starting_stage(pool: PgPool) {
    let mut db = tx(&pool).await;
    widget_kind(&mut db).await;
    let flow = workflow::create(&mut db, "widget", "Empty", "")
        .await
        .unwrap();
    let planned = state(&mut db, "planned").await;
    workflow::set_stage(&mut db, flow, &stage(planned, 10, false))
        .await
        .unwrap();
    assert!(refusal(workflow::publish(&mut db, flow).await).contains("start"));
    let msg = db_message(
        sqlx::query("UPDATE workflows SET published_at = now() WHERE pkid = $1")
            .bind(flow)
            .execute(&mut *db)
            .await,
    );
    assert!(msg.contains("stage new items start in"), "{msg}");
}

#[sqlx::test(migrations = "../../migrations")]
async fn only_one_stage_starts_and_a_new_start_takes_over(pool: PgPool) {
    let mut db = tx(&pool).await;
    widget_kind(&mut db).await;
    let flow = widget_flow(&mut db, "Standard", true).await;
    let doing = state(&mut db, "in_progress").await;
    workflow::set_stage(&mut db, flow, &stage(doing, 20, true))
        .await
        .unwrap();
    let starts: Vec<_> = workflow::stages(&mut db, flow)
        .await
        .unwrap()
        .into_iter()
        .filter(|s| s.is_initial)
        .map(|s| s.code)
        .collect();
    assert_eq!(starts, ["in_progress"]);
    let msg = db_message(
        sqlx::query("UPDATE workflow_state_usage SET is_initial = TRUE WHERE workflow_id = $1")
            .bind(flow)
            .execute(&mut *db)
            .await,
    );
    assert!(
        msg.contains("one_start") || msg.contains("duplicate"),
        "{msg}"
    );
}

// ===== Drafts =====

#[sqlx::test(migrations = "../../migrations")]
async fn stages_keep_their_labels_order_and_deadlines(pool: PgPool) {
    let mut db = tx(&pool).await;
    widget_kind(&mut db).await;
    let flow = workflow::create(&mut db, "widget", "Timed", "")
        .await
        .unwrap();
    let [planned, ready] = [
        state(&mut db, "planned").await,
        state(&mut db, "ready").await,
    ];
    workflow::set_stage(
        &mut db,
        flow,
        &StageInput {
            label: Some("Needed".into()),
            due_before: Some("3 days".into()),
            ..stage(planned, 10, true)
        },
    )
    .await
    .unwrap();
    workflow::set_stage(
        &mut db,
        flow,
        &StageInput {
            due_before: Some("-1 day".into()),
            ..stage(ready, 20, false)
        },
    )
    .await
    .unwrap();
    let stages = workflow::stages(&mut db, flow).await.unwrap();
    let got: Vec<_> = stages
        .iter()
        .map(|s| (s.label.as_str(), s.sort_order, s.due_before_text.as_deref()))
        .collect();
    assert_eq!(
        got,
        [
            ("Needed", 10, Some("3 days")),
            ("Ready", 20, Some("-1 days"))
        ]
    );
    assert_eq!(stages[0].due_before.as_ref().map(|i| i.days), Some(3));

    // Not a length of time, a clash in the order, and a state that is switched off.
    let bad = StageInput {
        due_before: Some("soon".into()),
        ..stage(ready, 20, false)
    };
    assert!(refusal(workflow::set_stage(&mut db, flow, &bad).await).contains("length of time"));
    let approved = state(&mut db, "approved").await;
    sqlx::query("SAVEPOINT s").execute(&mut *db).await.unwrap();
    let clash = workflow::set_stage(&mut db, flow, &stage(approved, 10, false)).await;
    match clash {
        Err(Error::Database(sqlx::Error::Database(e))) => {
            assert_eq!(e.constraint(), Some("workflow_state_usage_order_unique"))
        }
        other => panic!("expected the order clash, got {other:?}"),
    }
    sqlx::query("ROLLBACK TO SAVEPOINT s")
        .execute(&mut *db)
        .await
        .unwrap();
    workflow::update_state(&mut db, approved, "Approved", false)
        .await
        .unwrap();
    let msg = refusal(workflow::set_stage(&mut db, flow, &stage(approved, 30, false)).await);
    assert!(msg.contains("switched off"), "{msg}");
}

#[sqlx::test(migrations = "../../migrations")]
async fn removing_a_stage_copies_the_draft_without_it_or_its_steps(pool: PgPool) {
    let mut db = tx(&pool).await;
    widget_kind(&mut db).await;
    let old = widget_flow(&mut db, "Standard", true).await;
    let dropped = state(&mut db, "not_needed").await;
    let new = workflow::remove_stage(&mut db, old, dropped).await.unwrap();
    assert_ne!(new, old);

    let codes: Vec<_> = workflow::stages(&mut db, new)
        .await
        .unwrap()
        .into_iter()
        .map(|s| s.code)
        .collect();
    assert_eq!(codes, ["planned", "in_progress", "ready"]);
    assert_eq!(workflow::transitions(&mut db, new).await.unwrap().len(), 2);
    let v = workflow::version(&mut db, new).await.unwrap();
    assert_eq!((v.version, v.status), (1, Status::Draft));

    // The old copy is discarded, stays on record, and never changes again.
    let gone = workflow::version(&mut db, old).await.unwrap();
    assert_eq!(gone.status, Status::Discarded);
    assert_eq!(workflow::stages(&mut db, old).await.unwrap().len(), 4);
    sqlx::query("SAVEPOINT s").execute(&mut *db).await.unwrap();
    let msg = db_message(
        sqlx::query("UPDATE workflows SET archived_at = NULL WHERE pkid = $1")
            .bind(old)
            .execute(&mut *db)
            .await,
    );
    assert!(msg.contains("discarded"), "{msg}");
    sqlx::query("ROLLBACK TO SAVEPOINT s")
        .execute(&mut *db)
        .await
        .unwrap();

    // A step comes out the same way.
    let step = workflow::transitions(&mut db, new).await.unwrap()[0].pkid;
    let newer = workflow::remove_step(&mut db, new, step).await.unwrap();
    assert_eq!(
        workflow::transitions(&mut db, newer).await.unwrap().len(),
        1
    );
    assert_eq!(workflow::stages(&mut db, newer).await.unwrap().len(), 3);
}

#[sqlx::test(migrations = "../../migrations")]
async fn steps_must_join_two_stages_of_the_draft(pool: PgPool) {
    let mut db = tx(&pool).await;
    widget_kind(&mut db).await;
    let flow = widget_flow(&mut db, "Standard", true).await;
    let [planned, doing, approved] = [
        state(&mut db, "planned").await,
        state(&mut db, "in_progress").await,
        state(&mut db, "approved").await,
    ];
    assert!(
        refusal(workflow::add_step(&mut db, flow, planned, approved, None).await)
            .contains("Both ends")
    );
    assert!(
        refusal(workflow::add_step(&mut db, flow, planned, planned, None).await)
            .contains("different")
    );
    assert!(
        refusal(workflow::add_step(&mut db, flow, planned, doing, None).await).contains("already")
    );
    let msg = db_message(
        sqlx::query("INSERT INTO workflow_transitions (workflow_id, from_state_id, to_state_id, sort_order) VALUES ($1, $2, $3, 1)")
            .bind(flow)
            .bind(planned)
            .bind(approved)
            .execute(&mut *db)
            .await,
    );
    assert!(msg.contains("foreign key"), "{msg}");
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_new_version_copies_everything_and_takes_over_when_published(pool: PgPool) {
    let mut db = tx(&pool).await;
    widget_kind(&mut db).await;
    let v1 = widget_flow(&mut db, "Standard", false).await;
    workflow::make_default(&mut db, v1).await.unwrap();
    let v2 = workflow::new_version(&mut db, v1).await.unwrap();

    let v = workflow::version(&mut db, v2).await.unwrap();
    assert_eq!(
        (v.name.as_str(), v.version, v.status, v.is_default),
        ("Standard", 2, Status::Draft, false)
    );
    assert_eq!(workflow::stages(&mut db, v2).await.unwrap().len(), 4);
    assert_eq!(workflow::transitions(&mut db, v2).await.unwrap().len(), 3);
    // One draft at a time.
    assert!(refusal(workflow::new_version(&mut db, v1).await).contains("already a draft"));

    workflow::publish(&mut db, v2).await.unwrap();
    let old = workflow::version(&mut db, v1).await.unwrap();
    assert_eq!((old.status, old.is_default), (Status::Retired, false));
    let new = workflow::version(&mut db, v2).await.unwrap();
    assert_eq!((new.status, new.is_default), (Status::Published, true));
    let offered = workflow::offered(&mut db, &WIDGET, None).await.unwrap();
    assert_eq!(offered.iter().map(|o| o.pkid).collect::<Vec<_>>(), [v2]);
    let all = workflow::versions_like(&mut db, v1).await.unwrap();
    assert_eq!(all.iter().map(|v| v.version).collect::<Vec<_>>(), [2, 1]);

    // A retired version can still be copied; the next number follows the newest.
    let v3 = workflow::new_version(&mut db, v1).await.unwrap();
    assert_eq!(workflow::version(&mut db, v3).await.unwrap().version, 3);
}

#[sqlx::test(migrations = "../../migrations")]
async fn names_are_unique_per_kind_but_discarded_drafts_step_aside(pool: PgPool) {
    let mut db = tx(&pool).await;
    widget_kind(&mut db).await;
    let first = workflow::create(&mut db, "widget", "Quick", "")
        .await
        .unwrap();
    assert!(refusal(workflow::create(&mut db, "widget", "quick", "").await).contains("already"));
    workflow::discard(&mut db, first).await.unwrap();
    workflow::create(&mut db, "widget", "Quick", "")
        .await
        .unwrap();
    // The same name for another kind is fine.
    workflow::create(&mut db, "video", "Quick", "")
        .await
        .unwrap();
}

// ===== Defaults =====

#[sqlx::test(migrations = "../../migrations")]
async fn one_default_per_kind_and_never_a_draft_or_retired(pool: PgPool) {
    let mut db = tx(&pool).await;
    widget_kind(&mut db).await;
    let a = widget_flow(&mut db, "A", false).await;
    let b = widget_flow(&mut db, "B", false).await;
    let draft = widget_flow(&mut db, "C", true).await;
    workflow::make_default(&mut db, a).await.unwrap();
    workflow::make_default(&mut db, b).await.unwrap();
    assert!(!workflow::version(&mut db, a).await.unwrap().is_default);
    let offered = workflow::offered(&mut db, &WIDGET, None).await.unwrap();
    assert_eq!(offered[0].pkid, b, "the default is offered first");

    assert!(refusal(workflow::make_default(&mut db, draft).await).contains("published"));
    assert!(refusal(workflow::retire(&mut db, b).await).contains("default"));
    sqlx::query("SAVEPOINT s").execute(&mut *db).await.unwrap();
    let err = sqlx::query("UPDATE workflows SET is_default = TRUE WHERE pkid = $1")
        .bind(draft)
        .execute(&mut *db)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("workflows_default_is_published"),
        "{err}"
    );
    sqlx::query("ROLLBACK TO SAVEPOINT s")
        .execute(&mut *db)
        .await
        .unwrap();
    sqlx::query("SAVEPOINT s").execute(&mut *db).await.unwrap();
    let err = sqlx::query("UPDATE workflows SET is_default = TRUE WHERE pkid = $1")
        .bind(a)
        .execute(&mut *db)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("workflows_one_default"), "{err}");
    sqlx::query("ROLLBACK TO SAVEPOINT s")
        .execute(&mut *db)
        .await
        .unwrap();
    let err = sqlx::query("UPDATE workflows SET archived_at = now() WHERE pkid = $1")
        .bind(b)
        .execute(&mut *db)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("workflows_default_not_archived"),
        "{err}"
    );
}

// ===== Subtypes =====

#[sqlx::test(migrations = "../../migrations")]
async fn each_subtype_is_offered_only_the_workflows_tagged_for_it(pool: PgPool) {
    let mut db = tx(&pool).await;
    sqlx::raw_sql(
        "INSERT INTO workflow_kinds (code, label, sort_order) VALUES ('gadget', 'Gadget', 910);
         INSERT INTO workflow_subtypes (kind, code, label, sort_order)
         VALUES ('gadget', 'small', 'Small', 10), ('gadget', 'large', 'Large', 20);",
    )
    .execute(&mut *db)
    .await
    .unwrap();
    gadget_table(&mut db).await;
    let planned = state(&mut db, "planned").await;
    let small = workflow::create(&mut db, "gadget", "Small things", "")
        .await
        .unwrap();
    workflow::set_stage(&mut db, small, &stage(planned, 10, true))
        .await
        .unwrap();
    // A kind with subtypes needs at least one tag to publish.
    assert!(refusal(workflow::publish(&mut db, small).await).contains("type"));
    workflow::tag(&mut db, small, "small").await.unwrap();
    assert!(refusal(workflow::tag(&mut db, small, "huge").await).contains("isn't one"));
    workflow::publish(&mut db, small).await.unwrap();
    assert!(refusal(workflow::tag(&mut db, small, "large").await).contains("published"));

    let names = |o: Vec<workflow::Offered>| o.into_iter().map(|o| o.name).collect::<Vec<_>>();
    assert_eq!(
        names(
            workflow::offered(&mut db, &GADGET, Some("small"))
                .await
                .unwrap()
        ),
        ["Small things"]
    );
    assert!(workflow::offered(&mut db, &GADGET, Some("large"))
        .await
        .unwrap()
        .is_empty());
    let msg = refusal(workflow::start(&mut db, &GADGET, None, Some("large")).await);
    assert!(msg.contains("No published workflow"), "{msg}");
    workflow::check_subtype(&mut db, small, "small")
        .await
        .unwrap();
    assert!(
        refusal(workflow::check_subtype(&mut db, small, "large").await).contains("isn't meant")
    );

    let at = workflow::start(&mut db, &GADGET, None, Some("small"))
        .await
        .unwrap();
    let insert = |subtype: &'static str| {
        sqlx::query(
            "INSERT INTO gadgets (workflow_id, state_id, workflow_subtype) VALUES ($1, $2, $3)",
        )
        .bind(at.workflow_id)
        .bind(at.state_id)
        .bind(subtype)
    };
    insert("small").execute(&mut *db).await.unwrap();
    let msg = db_message(insert("large").execute(&mut *db).await);
    assert!(msg.contains("foreign key"), "{msg}");
}

#[sqlx::test(migrations = "../../migrations")]
async fn untagging_a_draft_copies_it_without_the_tag(pool: PgPool) {
    let mut db = tx(&pool).await;
    let food = workflow::offered(&mut db, &Kind("shoot_need"), Some("food"))
        .await
        .unwrap();
    assert_eq!(food[0].name, "Food");
    let draft = workflow::new_version(&mut db, food[0].pkid).await.unwrap();
    workflow::tag(&mut db, draft, "other").await.unwrap();
    assert_eq!(
        workflow::tags(&mut db, draft).await.unwrap(),
        ["food", "other"]
    );
    let draft = workflow::untag(&mut db, draft, "food").await.unwrap();
    assert_eq!(workflow::tags(&mut db, draft).await.unwrap(), ["other"]);
    assert_eq!(workflow::stages(&mut db, draft).await.unwrap().len(), 4);
}

// ===== The seeded workflows =====

#[sqlx::test(migrations = "../../migrations")]
async fn every_seeded_kind_has_a_published_default_that_starts_somewhere(pool: PgPool) {
    let mut db = tx(&pool).await;
    for (kind, first) in [
        ("video", "pitch"),
        ("segment", "planned"),
        ("asset", "planned"),
        ("publication", "planned"),
        ("equipment", "ready"),
        ("shoot_need", "planned"),
    ] {
        let subtype = (kind == "shoot_need").then_some("location");
        let at = workflow::start(&mut db, &Kind(kind), None, subtype)
            .await
            .unwrap();
        let v = workflow::version(&mut db, at.workflow_id).await.unwrap();
        assert_eq!(
            (v.name.as_str(), v.is_default),
            ("Standard", true),
            "{kind}"
        );
        let start = workflow::stages(&mut db, at.workflow_id)
            .await
            .unwrap()
            .into_iter()
            .find(|s| s.is_initial)
            .unwrap();
        assert_eq!(start.code, first, "{kind}");
    }
    // A rental's pick-up is due a day after the shoot.
    let rental = workflow::offered(&mut db, &Kind("shoot_need"), Some("rental"))
        .await
        .unwrap();
    let stages = workflow::stages(&mut db, rental[0].pkid).await.unwrap();
    let picked = stages.iter().find(|s| s.code == "in_use").unwrap();
    assert_eq!(picked.label, "Picked up");
    assert_eq!(picked.due_before.as_ref().map(|i| i.days), Some(-1));
}

// ===== Audit and no deletes =====

#[sqlx::test(migrations = "../../migrations")]
async fn crate_writes_are_audited_and_need_the_audit_context(pool: PgPool) {
    let mut db = tx(&pool).await;
    let id = workflow::create(&mut db, "video", "Live stream", "")
        .await
        .unwrap();
    db.commit().await.unwrap();
    let n: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_events WHERE object_type = 'workflows' AND object_id = $1 AND action = 'workflows.insert'",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(n, 1);

    let mut bare = pool.begin().await.unwrap();
    let err = workflow::create(&mut bare, "video", "Sneaky", "")
        .await
        .unwrap_err();
    assert!(err.to_string().contains("no audit context"), "{err}");
}

#[sqlx::test(migrations = "../../migrations")]
async fn nothing_in_the_workflow_tables_can_be_deleted(pool: PgPool) {
    let mut db = tx(&pool).await;
    for table in [
        "workflow_kinds",
        "workflow_states",
        "workflows",
        "workflow_state_usage",
        "workflow_transitions",
        "workflow_subtypes",
        "workflow_subtype_usage",
    ] {
        sqlx::query("SAVEPOINT s").execute(&mut *db).await.unwrap();
        let msg = db_message(
            sqlx::query(sqlx::AssertSqlSafe(format!("DELETE FROM {table}")))
                .execute(&mut *db)
                .await,
        );
        assert!(msg.contains("cannot be deleted"), "{table}: {msg}");
        sqlx::query("ROLLBACK TO SAVEPOINT s")
            .execute(&mut *db)
            .await
            .unwrap();
    }
    let row = sqlx::query("SELECT count(*) AS n FROM workflows")
        .fetch_one(&mut *db)
        .await
        .unwrap();
    assert_eq!(row.get::<i64, _>("n"), 10);
}

#[sqlx::test(migrations = "../../migrations")]
async fn new_states_get_a_code_from_their_label(pool: PgPool) {
    let mut db = tx(&pool).await;
    let id = workflow::add_state(&mut db, "Colour grading")
        .await
        .unwrap();
    let states = workflow::states(&mut db).await.unwrap();
    let added = states.iter().find(|s| s.pkid == id).unwrap();
    assert_eq!(
        (added.code.as_str(), added.label.as_str()),
        ("colour_grading", "Colour grading")
    );
    assert_eq!(states.last().unwrap().pkid, id, "added at the end");
    for (label, constraint) in [
        ("colour  grading", "workflow_states_code_key"),
        ("!!", "workflow_states_code_check"),
    ] {
        sqlx::query("SAVEPOINT s").execute(&mut *db).await.unwrap();
        match workflow::add_state(&mut db, label).await {
            Err(Error::Database(sqlx::Error::Database(e))) => {
                assert_eq!(e.constraint(), Some(constraint), "{label}")
            }
            other => panic!("expected {constraint}, got {other:?}"),
        }
        sqlx::query("ROLLBACK TO SAVEPOINT s")
            .execute(&mut *db)
            .await
            .unwrap();
    }
}
