//! The Workflows screen end to end through the router: who may open it and do what, building a
//! draft, publishing it, new versions, the shared states, and that every change is audited.

mod common;

use axum::http::StatusCode;
use common::*;
use sqlx::PgPool;
use uuid::Uuid;

/// Someone holding a company-wide role with these flags on the Workflows screen.
async fn workflow_person(
    pool: &PgPool,
    login_name: &str,
    insert: bool,
    modify: bool,
    delete: bool,
) -> (Uuid, Browser) {
    let mut tx = audit_tx(pool).await;
    let user = add_user(&mut tx, login_name).await;
    let group = sqlx::query_scalar!(
        "INSERT INTO groups (name) VALUES ($1) RETURNING pkid",
        format!("{login_name} group")
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO group_members (group_id, user_id, starts_at, employment)
         SELECT $1, pkid, started_at, employment FROM users WHERE pkid = $2",
        group,
        user
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let role = sqlx::query_scalar!(
        "INSERT INTO roles (name) VALUES ($1) RETURNING pkid",
        format!("{login_name} role")
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO role_permissions (role_id, screen_id, can_insert, can_modify, can_delete)
         SELECT $1, pkid, $2, $3, $4 FROM screens WHERE code = 'workflows'",
        role,
        insert,
        modify,
        delete
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO company_grants (group_id, role_id, starts_at) VALUES ($1, $2, now() - interval '1 hour')",
        group,
        role
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let mut browser = Browser::new(pool).await;
    let page = browser.sign_in(login_name, GOOD_PASSWORD).await;
    assert_eq!(page.location.as_deref(), Some("/dashboard"));
    (user, browser)
}

async fn standard_video(pool: &PgPool) -> Uuid {
    sqlx::query_scalar!(
        "SELECT pkid FROM workflows WHERE kind = 'video' AND name = 'Standard' AND version = 1"
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn state_id(pool: &PgPool, code: &str) -> String {
    sqlx::query_scalar!(
        "SELECT pkid::text AS \"id!\" FROM workflow_states WHERE code = $1",
        code
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Posts one button on a version's page.
async fn act(browser: &mut Browser, id: Uuid, fields: &[(&str, &str)]) -> Page {
    let uri = format!("/workflows/{id}");
    let csrf = browser.get(&uri).await.csrf_token();
    let mut all = vec![("csrf_token", csrf.as_str())];
    all.extend_from_slice(fields);
    browser.post(&uri, &all).await
}

fn id_in(location: &str) -> Uuid {
    let tail = location.trim_start_matches("/workflows/");
    Uuid::parse_str(tail.split('?').next().unwrap()).unwrap()
}

#[sqlx::test]
async fn only_people_with_the_workflows_screen_open_it(pool: PgPool) {
    let flow = standard_video(&pool).await;
    let mut stranger = Browser::new(&pool).await;
    assert_eq!(
        stranger.get("/workflows").await.location.as_deref(),
        Some("/login")
    );

    let (_, mut sam) = plain_browser(&pool, "sam").await;
    for uri in [
        "/workflows".to_string(),
        "/workflows/new".to_string(),
        format!("/workflows/{flow}"),
        "/workflows/states".to_string(),
        "/workflows/export/csv".to_string(),
    ] {
        assert_eq!(sam.get(&uri).await.status, StatusCode::FORBIDDEN, "{uri}");
    }
    assert!(!sam
        .get("/dashboard")
        .await
        .body
        .contains("href=\"/workflows\""));
    let csrf = sam.get("/dashboard").await.csrf_token();
    let page = sam
        .post(
            &format!("/workflows/{flow}"),
            &[("csrf_token", &csrf), ("action", "new_version")],
        )
        .await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);

    let (_, mut ada) = admin_browser(&pool, "ada").await;
    let list = ada.get("/workflows").await;
    assert_eq!(list.status, StatusCode::OK);
    assert!(list.body.contains("Shoot need") && list.body.contains("Permit"));
    assert_eq!(
        ada.get(&format!("/workflows/{flow}")).await.status,
        StatusCode::OK
    );
}

#[sqlx::test]
async fn viewers_see_workflows_but_change_nothing(pool: PgPool) {
    let flow = standard_video(&pool).await;
    let (_, mut vic) = workflow_person(&pool, "vic", false, false, false).await;
    assert!(vic
        .get("/dashboard")
        .await
        .body
        .contains("href=\"/workflows\""));

    let page = vic.get(&format!("/workflows/{flow}")).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("Green-light"));
    assert!(
        page.body.contains("class=\"mermaid\""),
        "the steps are drawn as a diagram"
    );
    for button in [
        ">Publish<",
        "Make a new version",
        ">Retire<",
        "Edit the description",
    ] {
        assert!(!page.body.contains(button), "{button}");
    }
    assert_eq!(
        vic.get("/workflows/new").await.status,
        StatusCode::FORBIDDEN
    );

    for action in ["new_version", "make_default", "retire", "describe"] {
        let page = act(&mut vic, flow, &[("action", action), ("description", "x")]).await;
        assert_eq!(page.status, StatusCode::FORBIDDEN, "{action}");
    }
    let versions = sqlx::query_scalar!("SELECT count(*) AS \"n!\" FROM workflows")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(versions, 10);
}

#[sqlx::test]
async fn each_action_needs_its_own_permission(pool: PgPool) {
    let flow = standard_video(&pool).await;
    // Modify but not insert or delete: may edit drafts, but not copy or retire.
    let (_, mut mo) = workflow_person(&pool, "mo", false, true, false).await;
    let page = act(&mut mo, flow, &[("action", "new_version")]).await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);
    let page = act(&mut mo, flow, &[("action", "retire")]).await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);
    let page = act(
        &mut mo,
        flow,
        &[("action", "describe"), ("description", "Our usual one.")],
    )
    .await;
    assert_eq!(
        page.location.as_deref(),
        Some(format!("/workflows/{flow}?notice=saved").as_str())
    );
}

#[sqlx::test]
async fn a_draft_is_built_published_and_copied_through_the_screen(pool: PgPool) {
    let (bea_id, mut bea) = workflow_person(&pool, "bea", true, true, true).await;

    // Start a draft for videos.
    let new_page = bea.get("/workflows/new").await;
    assert_eq!(new_page.status, StatusCode::OK);
    let video_kind = sqlx::query_scalar!(
        "SELECT pkid::text AS \"id!\" FROM workflow_kinds WHERE code = 'video'"
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let csrf = new_page.csrf_token();
    let page = bea
        .post(
            "/workflows",
            &[
                ("csrf_token", &csrf),
                ("kind", &video_kind),
                ("name", "Live stream"),
                ("description", ""),
            ],
        )
        .await;
    let location = page.location.expect("redirects to the new draft");
    let draft = id_in(&location);

    // The same name again is refused in words.
    let page = bea
        .post(
            "/workflows",
            &[
                ("csrf_token", &csrf),
                ("kind", &video_kind),
                ("name", "standard"),
                ("description", ""),
            ],
        )
        .await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(
        page.body.contains("already a workflow with that name"),
        "{}",
        page.body
    );

    // Publishing an empty draft is refused in words.
    let page = act(&mut bea, draft, &[("action", "publish")]).await;
    assert!(
        page.body.contains("Pick the stage new items start in"),
        "{}",
        page.body
    );

    // Stages: a planned start, a live one, and a bad deadline refused.
    let planned = state_id(&pool, "planned").await;
    let live = state_id(&pool, "published").await;
    let dropped = state_id(&pool, "not_needed").await;
    for (state, label, order, initial) in [
        (&planned, "Booked", "10", true),
        (&live, "On air", "20", false),
        (&dropped, "", "30", false),
    ] {
        let mut fields = vec![
            ("action", "set_stage"),
            ("state_id", state.as_str()),
            ("label", label),
            ("sort_order", order),
            ("due_before", "2 days"),
        ];
        if initial {
            fields.push(("is_initial", "on"));
        }
        let page = act(&mut bea, draft, &fields).await;
        assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    }
    let page = act(
        &mut bea,
        draft,
        &[
            ("action", "set_stage"),
            ("state_id", &live),
            ("sort_order", "20"),
            ("due_before", "whenever"),
        ],
    )
    .await;
    assert!(page.body.contains("length of time"), "{}", page.body);
    let page = act(
        &mut bea,
        draft,
        &[
            ("action", "set_stage"),
            ("state_id", &live),
            ("sort_order", "10"),
        ],
    )
    .await;
    assert!(
        page.body.contains("already has that place in the order"),
        "{}",
        page.body
    );

    // Steps.
    let page = act(
        &mut bea,
        draft,
        &[
            ("action", "add_step"),
            ("from_state_id", &planned),
            ("to_state_id", &live),
            ("label", "Go live"),
        ],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER);
    let page = act(
        &mut bea,
        draft,
        &[
            ("action", "add_step"),
            ("from_state_id", &planned),
            ("to_state_id", &dropped),
            ("label", "Cancel"),
        ],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER);
    let shown = bea.get(&format!("/workflows/{draft}")).await;
    assert!(shown.body.contains("Go live") && shown.body.contains("On air"));

    // Taking the Cancel stage out copies the draft without it and its step.
    let page = act(
        &mut bea,
        draft,
        &[("action", "remove_stage"), ("state_id", &dropped)],
    )
    .await;
    let draft2 = id_in(&page.location.unwrap());
    assert_ne!(draft2, draft);
    assert_eq!(
        bea.get(&format!("/workflows/{draft}")).await.status,
        StatusCode::NOT_FOUND
    );
    let shown = bea.get(&format!("/workflows/{draft2}")).await;
    assert!(!shown.body.contains("Cancel"));

    // Publish.
    let page = act(&mut bea, draft2, &[("action", "publish")]).await;
    assert_eq!(
        page.location.as_deref(),
        Some(format!("/workflows/{draft2}?notice=published").as_str())
    );
    let shown = bea.get(&format!("/workflows/{draft2}")).await;
    assert!(shown.body.contains("Published") && !shown.body.contains(">Publish<"));
    // A published version's stages can't change, even by posting directly.
    let page = act(
        &mut bea,
        draft2,
        &[
            ("action", "set_stage"),
            ("state_id", &dropped),
            ("sort_order", "30"),
        ],
    )
    .await;
    assert!(
        page.body
            .contains("That version is published, so it can&#39;t change"),
        "{}",
        page.body
    );

    // A new version is a draft copy, numbered 2.
    let page = act(&mut bea, draft2, &[("action", "new_version")]).await;
    let v2 = id_in(&page.location.unwrap());
    let shown = bea.get(&format!("/workflows/{v2}")).await;
    assert!(shown.body.contains("Live stream v2") && shown.body.contains("Draft"));
    assert!(shown.body.contains("Go live"));

    // Discarding it goes back to the list.
    let page = act(&mut bea, v2, &[("action", "discard")]).await;
    assert_eq!(
        page.location.as_deref(),
        Some("/workflows?notice=discarded")
    );

    // Everything Bea did is in the audit log under her name.
    let actions = sqlx::query_scalar!(
        "SELECT DISTINCT action AS \"action!\" FROM audit_events WHERE actor_user_id = $1 ORDER BY 1",
        bea_id
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    for expected in [
        "workflows.insert",
        "workflows.update",
        "workflow_state_usage.insert",
        "workflow_transitions.insert",
    ] {
        assert!(
            actions.iter().any(|a| a == expected),
            "{expected} in {actions:?}"
        );
    }
}

#[sqlx::test]
async fn shoot_need_types_are_ticked_on_drafts(pool: PgPool) {
    let food = sqlx::query_scalar!(
        "SELECT pkid FROM workflows WHERE kind = 'shoot_need' AND name = 'Food'"
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let (_, mut bea) = workflow_person(&pool, "bea", true, true, true).await;
    let page = act(&mut bea, food, &[("action", "new_version")]).await;
    let draft = id_in(&page.location.unwrap());
    let shown = bea.get(&format!("/workflows/{draft}")).await;
    assert!(shown.body.contains("Types it serves") && shown.body.contains("Rented gear"));

    // Swap food for props.
    let page = act(
        &mut bea,
        draft,
        &[("action", "set_types"), ("type_props", "on")],
    )
    .await;
    let draft = id_in(&page.location.unwrap());
    let tags = sqlx::query_scalar!(
        "SELECT subtype FROM workflow_subtype_usage WHERE workflow_id = $1",
        draft
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(tags, ["props"]);

    // None ticked can't be published.
    let page = act(&mut bea, draft, &[("action", "set_types")]).await;
    let draft = id_in(&page.location.unwrap());
    let page = act(&mut bea, draft, &[("action", "publish")]).await;
    assert!(
        page.body.contains("Tick at least one type"),
        "{}",
        page.body
    );
}

#[sqlx::test]
async fn the_default_moves_but_never_leaves_a_kind_without_one(pool: PgPool) {
    let standard = standard_video(&pool).await;
    let short =
        sqlx::query_scalar!("SELECT pkid FROM workflows WHERE kind = 'video' AND name = 'Short'")
            .fetch_one(&pool)
            .await
            .unwrap();
    let (_, mut bea) = workflow_person(&pool, "bea", true, true, true).await;
    let page = act(&mut bea, standard, &[("action", "retire")]).await;
    assert!(
        page.body.contains("make another one the default first"),
        "{}",
        page.body
    );

    act(&mut bea, short, &[("action", "make_default")]).await;
    let page = act(&mut bea, standard, &[("action", "retire")]).await;
    assert_eq!(page.location.as_deref(), Some("/workflows?notice=retired"));
    assert_eq!(
        bea.get(&format!("/workflows/{standard}")).await.status,
        StatusCode::NOT_FOUND
    );
    let list = bea.get("/workflows?notice=retired").await;
    assert!(list.body.contains("Retired: no longer offered"));
    assert!(list.body.contains("Short"));
}

#[sqlx::test]
async fn states_are_added_and_switched_off_through_the_screen(pool: PgPool) {
    let (_, mut vic) = workflow_person(&pool, "vic", false, false, false).await;
    assert_eq!(vic.get("/workflows/states").await.status, StatusCode::OK);
    assert_eq!(
        vic.get("/workflows/states/new").await.status,
        StatusCode::FORBIDDEN
    );

    let (_, mut bea) = workflow_person(&pool, "bea", true, true, false).await;
    let csrf = bea.get("/workflows/states/new").await.csrf_token();
    let page = bea
        .post(
            "/workflows/states",
            &[
                ("csrf_token", &csrf),
                ("label", "Colour grading"),
                ("is_active", "true"),
            ],
        )
        .await;
    let location = page.location.expect("added");
    let id = Uuid::parse_str(
        location
            .trim_start_matches("/workflows/states/")
            .split('?')
            .next()
            .unwrap(),
    )
    .unwrap();
    let page = bea
        .post(
            "/workflows/states",
            &[
                ("csrf_token", &csrf),
                ("label", "colour grading"),
                ("is_active", "true"),
            ],
        )
        .await;
    assert!(
        page.body.contains("already a state with that name"),
        "{}",
        page.body
    );

    let page = bea
        .post(
            &format!("/workflows/states/{id}"),
            &[("csrf_token", &csrf), ("label", "Colour grade")],
        )
        .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER);
    let row = sqlx::query!(
        "SELECT code, label, is_active FROM workflow_states WHERE pkid = $1",
        id
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (row.code.as_str(), row.label.as_str(), row.is_active),
        ("colour_grading", "Colour grade", false)
    );

    // A viewer can't change a state.
    let csrf = vic.get("/workflows/states").await.csrf_token();
    let page = vic
        .post(
            &format!("/workflows/states/{id}"),
            &[("csrf_token", &csrf), ("label", "Sneaky")],
        )
        .await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);
}
