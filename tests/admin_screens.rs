//! The admin screens end to end through the router: who may open them, the forms, the rules
//! the database keeps, and that what admins do really changes who can do what.

mod common;

use axum::http::StatusCode;
use common::*;
use media_calendar_manager::markdown;
use sqlx::PgPool;
use uuid::Uuid;

async fn token(browser: &mut Browser, uri: &str) -> String {
    browser.get(uri).await.csrf_token()
}

/// Posts a form taken from `page_uri`, with its CSRF token.
async fn submit(
    browser: &mut Browser,
    page_uri: &str,
    action: &str,
    fields: &[(&str, &str)],
) -> Page {
    let csrf = token(browser, page_uri).await;
    let mut all = vec![("csrf_token", csrf.as_str())];
    all.extend_from_slice(fields);
    browser.post(action, &all).await
}

fn id_from(location: &str) -> Uuid {
    let tail = location.rsplit('/').next().unwrap();
    Uuid::parse_str(tail.split('?').next().unwrap()).unwrap()
}

async fn utc_zone(pool: &PgPool) -> String {
    sqlx::query_scalar!("SELECT pkid::text AS \"id!\" FROM time_zones WHERE code = 'UTC'")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test]
async fn only_admins_open_the_admin_screens(pool: PgPool) {
    let mut stranger = Browser::new(&pool).await;
    assert_eq!(
        stranger.get("/admin/users").await.location.as_deref(),
        Some("/login")
    );

    let (_, mut sam) = plain_browser(&pool, "sam").await;
    for uri in [
        "/admin/users",
        "/admin/users/new",
        "/admin/groups",
        "/admin/roles",
        "/admin/grants",
        "/admin/users/export/csv",
        "/activity",
    ] {
        assert_eq!(sam.get(uri).await.status, StatusCode::FORBIDDEN, "{uri}");
    }
    let csrf = token(&mut sam, "/dashboard").await;
    let page = sam
        .post(
            "/admin/groups",
            &[("csrf_token", &csrf), ("name", "Sneaky")],
        )
        .await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);
    let groups = sqlx::query_scalar!("SELECT count(*) AS \"n!\" FROM groups WHERE name = 'Sneaky'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(groups, 0);

    let (_, mut admin) = admin_browser(&pool, "ada").await;
    for uri in [
        "/admin/users",
        "/admin/groups",
        "/admin/roles",
        "/admin/grants",
        "/activity",
    ] {
        assert_eq!(admin.get(uri).await.status, StatusCode::OK, "{uri}");
    }
    assert!(admin.get("/dashboard").await.body.contains("/admin/users"));
}

#[sqlx::test]
async fn an_admin_adds_a_user_and_the_log_names_them(pool: PgPool) {
    let (ada, mut admin) = admin_browser(&pool, "ada").await;
    let zone = utc_zone(&pool).await;
    let page = submit(
        &mut admin,
        "/admin/users/new",
        "/admin/users",
        &[
            ("display_name", "Zed Rivera"),
            ("login_name", "  Zed.Rivera "),
            ("email", "zed@example.com"),
            ("time_zone_id", &zone),
            ("can_login", "true"),
            ("started_at", "2026-01-05T09:00"),
        ],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let id = id_from(page.location.as_deref().unwrap());

    let user = sqlx::query!(
        "SELECT login_name, password_hash, must_change_password FROM users WHERE pkid = $1",
        id
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(user.login_name, "zed.rivera");
    assert!(user.password_hash.is_none());
    assert!(user.must_change_password);

    let actor = sqlx::query_scalar!(
        "SELECT actor_user_id FROM audit_events WHERE action = 'users.insert' AND object_id = $1",
        id
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(actor, Some(ada));

    let list = admin.get("/admin/users").await;
    assert!(list.body.contains("Zed Rivera"));
    let page = admin.get(&format!("/admin/users/{id}")).await;
    assert!(page.body.contains("value=\"2026-01-05T09:00\""));
}

#[sqlx::test]
async fn a_bad_form_comes_back_with_the_reason(pool: PgPool) {
    let (_, mut admin) = admin_browser(&pool, "ada").await;
    let zone = utc_zone(&pool).await;
    let page = submit(
        &mut admin,
        "/admin/users/new",
        "/admin/users",
        &[
            ("display_name", "Bad"),
            ("login_name", "no spaces allowed"),
            ("time_zone_id", &zone),
            ("started_at", "2026-01-05T09:00"),
        ],
    )
    .await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("A login name is 1 to 64"));
    assert!(page.body.contains("value=\"no spaces allowed\""));

    let page = submit(
        &mut admin,
        "/admin/users/new",
        "/admin/users",
        &[
            ("display_name", ""),
            ("login_name", "ok"),
            ("started_at", "soon"),
        ],
    )
    .await;
    assert!(page.body.contains("Fill this in."));
    assert!(page.body.contains("Give a date and time."));

    let page = submit(
        &mut admin,
        "/admin/users/new",
        "/admin/users",
        &[
            ("display_name", "Ada again"),
            ("login_name", "ada"),
            ("time_zone_id", &zone),
            ("started_at", "2026-01-05T09:00"),
        ],
    )
    .await;
    assert!(page.body.contains("Someone else has that login name"));
}

#[sqlx::test]
async fn forms_without_the_csrf_token_are_refused(pool: PgPool) {
    let (_, mut admin) = admin_browser(&pool, "ada").await;
    admin.get("/admin/groups/new").await;
    let page = admin
        .post(
            "/admin/groups",
            &[("csrf_token", "forged"), ("name", "Editors")],
        )
        .await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);
    let page = admin.post("/admin/groups", &[("name", "Editors")]).await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);
}

#[sqlx::test]
async fn a_temporary_password_is_shown_once_and_never_logged(pool: PgPool) {
    let (ada, mut admin) = admin_browser(&pool, "ada").await;
    let mut tx = audit_tx(&pool).await;
    let sam = add_user(&mut tx, "sam").await;
    tx.commit().await.unwrap();

    let page = submit(
        &mut admin,
        &format!("/admin/users/{sam}"),
        &format!("/admin/users/{sam}/password"),
        &[],
    )
    .await;
    assert_eq!(page.status, StatusCode::OK);
    let start = page.body.find("<kbd>").unwrap() + 5;
    let end = page.body[start..].find("</kbd>").unwrap() + start;
    let temporary = page.body[start..end].to_string();
    assert!(temporary.len() >= 12);

    let logged = sqlx::query_scalar!(
        "SELECT count(*) AS \"n!\" FROM audit_events
          WHERE action = 'auth.password_reset' AND actor_user_id = $1 AND object_id = $2",
        ada,
        sam
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(logged, 1);
    let leaks = sqlx::query_scalar!(
        "SELECT count(*) AS \"n!\" FROM audit_events WHERE changes::text LIKE '%' || $1 || '%'",
        temporary
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(leaks, 0);

    let mut browser = Browser::new(&pool).await;
    let page = browser.sign_in("sam", &temporary).await;
    assert_eq!(page.location.as_deref(), Some("/account/password"));
}

/// The whole chain: a role with a screen, a group holding it, a member of the group. The
/// member's dashboard then lists the screen; archiving the group takes it away again.
#[sqlx::test]
async fn roles_groups_and_grants_give_access(pool: PgPool) {
    let (_, mut admin) = admin_browser(&pool, "ada").await;
    let (sam, mut sam_browser) = plain_browser(&pool, "sam").await;
    assert!(!sam_browser
        .get("/dashboard")
        .await
        .body
        .contains("<li>Videos</li>"));

    let page = submit(
        &mut admin,
        "/admin/roles/new",
        "/admin/roles",
        &[("name", "Editor"), ("description", "Edits videos.")],
    )
    .await;
    let role = id_from(page.location.as_deref().unwrap());
    let page = submit(
        &mut admin,
        &format!("/admin/roles/{role}"),
        &format!("/admin/roles/{role}/permissions"),
        &[("modify_videos", "on"), ("view_assets", "on")],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let perms = sqlx::query!(
        "SELECT s.code, rp.can_insert, rp.can_modify FROM role_permissions rp
           JOIN screens s ON s.pkid = rp.screen_id
          WHERE rp.role_id = $1 AND rp.archived_at IS NULL ORDER BY s.code",
        role
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(perms.len(), 2);
    assert_eq!(perms[1].code, "videos");
    assert!(perms[1].can_modify && !perms[1].can_insert);

    let page = submit(
        &mut admin,
        "/admin/groups/new",
        "/admin/groups",
        &[("name", "Editors")],
    )
    .await;
    let group = id_from(page.location.as_deref().unwrap());
    // Before sam started: refused, in words.
    let page = submit(
        &mut admin,
        &format!("/admin/groups/{group}"),
        &format!("/admin/groups/{group}/members"),
        &[
            ("user_id", &sam.to_string()),
            ("starts_at", "2020-01-01T00:00"),
        ],
    )
    .await;
    assert!(page.body.contains("outside the person&#39;s time"));
    let now = chrono::Utc::now().format("%Y-%m-%dT%H:%M").to_string();
    let page = submit(
        &mut admin,
        &format!("/admin/groups/{group}"),
        &format!("/admin/groups/{group}/members"),
        &[("user_id", &sam.to_string()), ("starts_at", &now)],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let page = submit(
        &mut admin,
        "/admin/grants/new",
        "/admin/grants",
        &[
            ("group_id", &group.to_string()),
            ("role_id", &role.to_string()),
            ("starts_at", "2020-01-01T00:00"),
        ],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);

    let dashboard = sam_browser.get("/dashboard").await;
    assert!(dashboard.body.contains("<li>Videos</li>"));
    assert!(dashboard.body.contains("<li>Assets</li>"));

    // The same role again for overlapping dates is refused, in words.
    let page = submit(
        &mut admin,
        "/admin/grants/new",
        "/admin/grants",
        &[
            ("group_id", &group.to_string()),
            ("role_id", &role.to_string()),
            ("starts_at", "2021-01-01T00:00"),
        ],
    )
    .await;
    assert!(page.body.contains("already holds that role"));

    // Unticking the screens archives their rows.
    submit(
        &mut admin,
        &format!("/admin/roles/{role}"),
        &format!("/admin/roles/{role}/permissions"),
        &[("view_videos", "on")],
    )
    .await;
    let live = sqlx::query_scalar!(
        "SELECT count(*) AS \"n!\" FROM role_permissions WHERE role_id = $1 AND archived_at IS NULL",
        role
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(live, 1);

    let page = submit(
        &mut admin,
        &format!("/admin/groups/{group}"),
        &format!("/admin/groups/{group}/archive"),
        &[],
    )
    .await;
    assert_eq!(
        page.location.as_deref(),
        Some("/admin/groups?notice=archived")
    );
    assert!(!sam_browser
        .get("/dashboard")
        .await
        .body
        .contains("<li>Videos</li>"));
    assert_eq!(
        admin.get(&format!("/admin/groups/{group}")).await.status,
        StatusCode::NOT_FOUND
    );
    assert!(!admin.get("/admin/groups").await.body.contains("Editors"));
}

#[sqlx::test]
async fn ending_a_user_ends_their_roles_and_memberships_with_them(pool: PgPool) {
    let (_, mut admin) = admin_browser(&pool, "ada").await;
    let zone = utc_zone(&pool).await;
    let mut tx = audit_tx(&pool).await;
    let sam = add_user(&mut tx, "sam").await;
    add_system_role(&mut tx, sam, "auditor").await;
    let group = sqlx::query_scalar!("INSERT INTO groups (name) VALUES ('Crew') RETURNING pkid")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    sqlx::query!(
        "INSERT INTO group_members (group_id, user_id, starts_at, employment)
         SELECT $1, pkid, started_at, employment FROM users WHERE pkid = $2",
        group,
        sam
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let ends = (chrono::Utc::now() + chrono::Duration::days(30))
        .format("%Y-%m-%dT%H:%M")
        .to_string();
    let started = sqlx::query_scalar!(
        "SELECT to_char(started_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI') AS \"s!\"
           FROM users WHERE pkid = $1",
        sam
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let page = submit(
        &mut admin,
        &format!("/admin/users/{sam}"),
        &format!("/admin/users/{sam}"),
        &[
            ("display_name", "Sam"),
            ("login_name", "sam"),
            ("time_zone_id", &zone),
            ("can_login", "true"),
            ("started_at", &started),
            ("ended_at", &ends),
        ],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let open = sqlx::query_scalar!(
        "SELECT (SELECT count(*) FROM system_roles WHERE user_id = $1 AND ends_at IS NULL)
              + (SELECT count(*) FROM group_members WHERE user_id = $1 AND ends_at IS NULL)
              AS \"n!\"",
        sam
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(open, 0);
}

#[sqlx::test]
async fn the_last_admin_cannot_be_ended(pool: PgPool) {
    let (ada, mut admin) = admin_browser(&pool, "ada").await;
    // The seeded admin stops being one, so ada is the last.
    let mut tx = audit_tx(&pool).await;
    sqlx::query!(
        "UPDATE system_roles SET ends_at = now() WHERE user_id = (SELECT pkid FROM users WHERE login_name = 'admin')"
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let role = sqlx::query_scalar!("SELECT pkid FROM system_roles WHERE user_id = $1", ada)
        .fetch_one(&pool)
        .await
        .unwrap();
    let page = submit(
        &mut admin,
        &format!("/admin/users/{ada}"),
        &format!("/admin/users/{ada}/roles/{role}/end"),
        &[],
    )
    .await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("would leave no admin"));
    let still = sqlx::query_scalar!("SELECT ends_at FROM system_roles WHERE pkid = $1", role)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(still.is_none());
}

#[sqlx::test]
async fn a_locked_account_cannot_sign_in_until_unlocked(pool: PgPool) {
    let (_, mut admin) = admin_browser(&pool, "ada").await;
    let mut tx = audit_tx(&pool).await;
    let sam = add_user(&mut tx, "sam").await;
    tx.commit().await.unwrap();
    submit(
        &mut admin,
        &format!("/admin/users/{sam}"),
        &format!("/admin/users/{sam}/lock"),
        &[("reason", "lost laptop")],
    )
    .await;
    let page = Browser::new(&pool)
        .await
        .sign_in("sam", GOOD_PASSWORD)
        .await;
    assert_eq!(page.status, StatusCode::OK); // the sign-in page again
    assert!(admin
        .get(&format!("/admin/users/{sam}"))
        .await
        .body
        .contains("lost laptop"));

    submit(
        &mut admin,
        &format!("/admin/users/{sam}"),
        &format!("/admin/users/{sam}/unlock"),
        &[],
    )
    .await;
    let page = Browser::new(&pool)
        .await
        .sign_in("sam", GOOD_PASSWORD)
        .await;
    assert_eq!(page.location.as_deref(), Some("/dashboard"));
}

#[sqlx::test]
async fn admins_add_and_end_auditors(pool: PgPool) {
    let (_, mut admin) = admin_browser(&pool, "ada").await;
    let mut tx = audit_tx(&pool).await;
    let sam = add_user(&mut tx, "sam").await;
    tx.commit().await.unwrap();
    let page = submit(
        &mut admin,
        &format!("/admin/users/{sam}"),
        &format!("/admin/users/{sam}/roles"),
        &[("role", "auditor"), ("starts_at", "2020-01-01T00:00")],
    )
    .await;
    // Before employment starts: refused, in words.
    assert!(
        page.body.contains("inside the person&#39;s time"),
        "{}",
        page.body
    );

    let today = chrono::Utc::now().format("%Y-%m-%dT%H:%M").to_string();
    let page = submit(
        &mut admin,
        &format!("/admin/users/{sam}"),
        &format!("/admin/users/{sam}/roles"),
        &[("role", "auditor"), ("starts_at", &today)],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    // Auditor and admin at once is refused.
    let page = submit(
        &mut admin,
        &format!("/admin/users/{sam}"),
        &format!("/admin/users/{sam}/roles"),
        &[("role", "admin"), ("starts_at", &today)],
    )
    .await;
    assert!(page.body.contains("never both"));
}

#[sqlx::test]
async fn ticking_a_checklist_changes_only_that_line(pool: PgPool) {
    let (_, mut admin) = admin_browser(&pool, "ada").await;
    let text = "To do:\n\n- [ ] brief the crew\n- [ ] book the van";
    let page = submit(
        &mut admin,
        "/admin/groups/new",
        "/admin/groups",
        &[("name", "Crew"), ("description", text)],
    )
    .await;
    let group = id_from(page.location.as_deref().unwrap());
    let page = admin.get(&format!("/admin/groups/{group}")).await;
    let tick = format!("/admin/groups/{group}/tick?field=description");
    assert!(page
        .body
        .contains(&format!("hx-post=\"{tick}\"").replace('&', "&amp;")));
    let csrf = page.csrf_token();

    let version = markdown::version_of_line(text, 3);
    let page = admin
        .post(
            &tick,
            &[("csrf_token", &csrf), ("line", "3"), ("version", &version)],
        )
        .await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.starts_with("<input type=\"checkbox\""));
    assert!(page.body.contains(" checked"));
    let stored = sqlx::query_scalar!("SELECT description FROM groups WHERE pkid = $1", group)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(stored, "To do:\n\n- [ ] brief the crew\n- [x] book the van");

    // The same tick again carries the old version of the line: refused.
    let page = admin
        .post(
            &tick,
            &[("csrf_token", &csrf), ("line", "3"), ("version", &version)],
        )
        .await;
    assert_eq!(page.status, StatusCode::CONFLICT);
    // A line that isn't a checklist item: refused.
    let page = admin
        .post(
            &tick,
            &[
                ("csrf_token", &csrf),
                ("line", "0"),
                ("version", &markdown::version_of_line(text, 0)),
            ],
        )
        .await;
    assert_eq!(page.status, StatusCode::CONFLICT);
    // Without the token: refused before anything is read.
    let page = admin
        .post(
            &tick,
            &[("csrf_token", "x"), ("line", "2"), ("version", "x")],
        )
        .await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);
}

#[sqlx::test]
async fn markdown_on_record_pages_is_safe_and_draws_diagrams(pool: PgPool) {
    let (_, mut admin) = admin_browser(&pool, "ada").await;
    let text = "<script>alert(1)</script>\n\n```mermaid\ngraph TD; A-->B\n```\n\n```svg\n<svg xmlns=\"http://www.w3.org/2000/svg\"><title>Plan</title></svg>\n```";
    let page = submit(
        &mut admin,
        "/admin/roles/new",
        "/admin/roles",
        &[("name", "Planner"), ("description", text)],
    )
    .await;
    let role = id_from(page.location.as_deref().unwrap());
    let page = admin.get(&format!("/admin/roles/{role}")).await;
    assert!(!page.body.contains("<script>alert"));
    assert!(page
        .body
        .contains("<pre class=\"mermaid\">graph TD; A--&gt;B"));
    assert!(page.body.contains("mermaid@11.17.2/dist/mermaid.min.js"));
    assert!(page.body.contains("alt=\"Plan\""));

    // A page without a diagram doesn't load Mermaid.
    let page = admin.get("/admin/users").await;
    assert!(!page.body.contains("mermaid.min.js"));

    let csrf = page.csrf_token();
    let page = admin
        .post(
            "/markdown/preview",
            &[
                ("csrf_token", &csrf),
                ("preview_field", "description"),
                (
                    "description",
                    "- [ ] one\n\n```mermaid\ngraph LR; X-->Y\n```",
                ),
            ],
        )
        .await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("<input type=\"checkbox\" disabled>"));
    assert!(page.body.contains("mermaid.min.js"));
    let page = admin
        .post("/markdown/preview", &[("csrf_token", "x"), ("text", "hi")])
        .await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);
}

#[sqlx::test]
async fn activity_shows_each_reader_only_their_rows(pool: PgPool) {
    let (ada, mut admin) = admin_browser(&pool, "ada").await;
    submit(
        &mut admin,
        "/admin/groups/new",
        "/admin/groups",
        &[("name", "Editors")],
    )
    .await;
    // A content row for some calendar. The audit log's calendar must be a real one.
    let mut tx = audit_tx(&pool).await;
    let calendar =
        sqlx::query_scalar!("INSERT INTO calendars (name) VALUES ('Main') RETURNING pkid")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    sqlx::query!(
        "INSERT INTO audit_events (calendar_id, action, object_type) VALUES ($1, 'videos.update', 'videos')",
        calendar
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let auditor = add_user(&mut tx, "aud").await;
    add_system_role(&mut tx, auditor, "auditor").await;
    tx.commit().await.unwrap();

    let page = admin
        .get("/activity?c=action&c=actor&f=action.eq&v=groups.insert")
        .await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("<td>groups.insert</td>"));
    assert!(!page.body.contains("<td>auth.login</td>"));
    assert!(page.body.contains("Ada"));
    // Newest first: the migrations' own rows (workflow seeds) come before these by id.
    let page = admin.get("/activity?c=action&s=-occurred_at").await;
    assert!(page.body.contains("videos.update"));

    let mut aud = Browser::new(&pool).await;
    aud.sign_in("aud", GOOD_PASSWORD).await;
    let page = aud.get("/activity?c=action&s=-occurred_at").await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("groups.insert"));
    assert!(!page.body.contains("videos.update"));
    // An auditor only views: no admin screens.
    assert_eq!(aud.get("/admin/groups").await.status, StatusCode::FORBIDDEN);
    let _ = ada;
}
