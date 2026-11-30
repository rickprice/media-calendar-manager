//! Lists through the router: arranging, filtering, saved views and exports, plus the rules
//! the database keeps for saved views.

mod common;

use axum::http::StatusCode;
use common::*;
use sqlx::PgPool;
use uuid::Uuid;

async fn add_people(pool: &PgPool, names: &[&str]) {
    let mut tx = audit_tx(pool).await;
    for name in names {
        add_user(&mut tx, name).await;
    }
    tx.commit().await.unwrap();
}

fn rows_of(body: &str) -> usize {
    body.split("<tbody>")
        .nth(1)
        .map(|t| {
            t.split("</tbody>")
                .next()
                .unwrap_or_default()
                .matches("<tr>")
                .count()
        })
        .unwrap_or(0)
}

#[sqlx::test]
async fn filters_and_sorts_come_from_the_url(pool: PgPool) {
    add_people(&pool, &["zed", "zara", "bo"]).await;
    let (_, mut admin) = admin_browser(&pool, "ada").await;

    let page = admin
        .get("/admin/users?c=login_name&c=display_name&s=-login_name&f=login_name.starts_with&v=z")
        .await;
    assert_eq!(page.status, StatusCode::OK);
    assert_eq!(rows_of(&page.body), 2);
    let zed = page.body.find(">zed<").unwrap();
    let zara = page.body.find(">zara<").unwrap();
    assert!(zed < zara, "sorted by login name, descending");
    assert!(page.body.contains("Login name starts with z"));
    // Hidden columns stay hidden.
    assert!(!page.body.contains(
        "<th scope=\"col\"><a href=\"/admin/users?c=login_name&amp;c=display_name&amp;s=started_at"
    ));

    // `in`, empty checks and booleans.
    let page = admin
        .get("/admin/users?c=login_name&f=login_name.in&v=bo&v=zed&f=email.is_empty&f=current.eq&v=true")
        .await;
    assert_eq!(rows_of(&page.body), 2);
}

#[sqlx::test]
async fn nothing_from_the_url_reaches_the_sql(pool: PgPool) {
    add_people(&pool, &["zed"]).await;
    let (_, mut admin) = admin_browser(&pool, "ada").await;
    for uri in [
        "/admin/users?c=password_hash",
        "/admin/users?c=login_name&s=password_hash",
        "/admin/users?c=login_name;DROP%20TABLE%20users",
        "/admin/users?c=login_name&f=login_name.eq&v=%27%20OR%201%3D1%20--",
        "/admin/users?c=login_name&f=password_hash.eq&v=x",
        "/admin/users?c=login_name&f=login_name.drop&v=x",
        "/admin/users?c=login_name&f=started_at.gt&v=now()",
        "/admin/users?c=login_name&f=login_name.contains&v=%25",
        "/admin/users?page=-4",
    ] {
        let page = admin.get(uri).await;
        assert_eq!(page.status, StatusCode::OK, "{uri}");
        assert!(!page.body.contains("$argon2"), "{uri}");
    }
    let page = admin
        .get("/admin/users?c=login_name&f=login_name.eq&v=%27%20OR%201%3D1%20--")
        .await;
    assert_eq!(rows_of(&page.body), 1); // "Nothing to show."
    assert!(page.body.contains("Nothing to show."));
    // A literal % matches only a literal %.
    let page = admin
        .get("/admin/users?c=login_name&f=login_name.contains&v=%25")
        .await;
    assert!(page.body.contains("Nothing to show."));
    let users = sqlx::query_scalar!("SELECT count(*) AS \"n!\" FROM users")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(users, 3); // admin, zed, ada
}

#[sqlx::test]
async fn the_arrange_form_reads_times_in_the_viewers_zone(pool: PgPool) {
    let (ada, mut admin) = admin_browser(&pool, "ada").await;
    let mut tx = audit_tx(&pool).await;
    sqlx::query!(
        "UPDATE users SET time_zone_id = (SELECT pkid FROM time_zones WHERE code = 'America/Toronto')
          WHERE pkid = $1",
        ada
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let page = admin
        .get(
            "/admin/users?arrange=1&show=login_name&pos_login_name=2&show=display_name&pos_display_name=1\
             &sort1=login_name&desc1=1&nf_col=started_at&nf_op=gt&nf_v1=2026-07-01+09%3A30",
        )
        .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER);
    let location = page.location.unwrap();
    assert_eq!(
        location,
        "/admin/users?c=display_name&c=login_name&s=-login_name&f=started_at.gt&v=2026-07-01T13%3A30%3A00Z"
    );
    let page = admin.get(&location).await;
    assert!(page.body.contains("Started after 2026-07-01 09:30"));

    // A filter that doesn't fit is left out, with a note.
    let page = admin
        .get("/admin/users?arrange=1&show=login_name&nf_col=login_name&nf_op=between&nf_v1=a")
        .await;
    let location = page.location.unwrap();
    assert!(location.ends_with("notice=bad_filter"));
    assert!(admin.get(&location).await.body.contains("didn&#39;t fit"));

    // Hiding every column brings the usual ones back.
    let page = admin.get("/admin/users?arrange=1").await;
    assert!(page
        .location
        .unwrap()
        .starts_with("/admin/users?c=display_name&c=login_name&c=system_role"));
}

#[sqlx::test]
async fn personal_views_belong_to_their_owner(pool: PgPool) {
    add_people(&pool, &["zed", "bo"]).await;
    let (ada, mut ada_b) = admin_browser(&pool, "ada").await;
    let (_, mut ben_b) = admin_browser(&pool, "ben").await;

    let csrf = ada_b.get("/admin/users").await.csrf_token();
    let page = ada_b
        .post(
            "/admin/users/views",
            &[
                ("csrf_token", &csrf),
                ("name", "Just Zed"),
                ("state", "c=login_name&f=login_name.eq&v=zed"),
                ("make_default", "1"),
            ],
        )
        .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER);
    let view = sqlx::query!(
        "SELECT pkid, owner_user_id, is_default, columns FROM list_views WHERE name = 'Just Zed'"
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(view.owner_user_id, Some(ada));
    assert!(view.is_default);
    assert_eq!(view.columns, vec!["login_name".to_string()]);

    // Ada's list opens on her default; Ben's doesn't, and he can't open hers by id.
    assert_eq!(rows_of(&ada_b.get("/admin/users").await.body), 1);
    assert!(rows_of(&ben_b.get("/admin/users").await.body) > 1);
    let page = ben_b.get(&format!("/admin/users?view={}", view.pkid)).await;
    assert!(!page.body.contains("Just Zed"));
    assert!(rows_of(&page.body) > 1);
    let csrf = ben_b.get("/admin/users").await.csrf_token();
    let page = ben_b
        .post(
            &format!("/admin/users/views/{}", view.pkid),
            &[("csrf_token", &csrf), ("action", "archive")],
        )
        .await;
    assert_eq!(page.status, StatusCode::NOT_FOUND);

    // Ada changes it, then removes it.
    let csrf = ada_b.get("/admin/users").await.csrf_token();
    let page = ada_b
        .post(
            &format!("/admin/users/views/{}", view.pkid),
            &[
                ("csrf_token", &csrf),
                ("action", "update"),
                ("state", "c=login_name&c=email&f=login_name.eq&v=bo"),
            ],
        )
        .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER);
    let page = ada_b.get("/admin/users").await;
    assert!(page.body.contains(">bo<"));
    assert!(!page.body.contains(">zed<"));
    let filters = sqlx::query_scalar!(
        "SELECT count(*) AS \"n!\" FROM list_view_filters WHERE view_id = $1 AND archived_at IS NULL",
        view.pkid
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(filters, 1);

    ada_b
        .post(
            &format!("/admin/users/views/{}", view.pkid),
            &[("csrf_token", &csrf), ("action", "archive")],
        )
        .await;
    let gone = sqlx::query!(
        "SELECT archived_at IS NOT NULL AS \"archived!\", is_default FROM list_views WHERE pkid = $1",
        view.pkid
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(gone.archived && !gone.is_default);
    assert!(rows_of(&ada_b.get("/admin/users").await.body) > 1);
}

#[sqlx::test]
async fn only_admins_keep_shared_views(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let aud = add_user(&mut tx, "aud").await;
    add_system_role(&mut tx, aud, "auditor").await;
    tx.commit().await.unwrap();
    let mut auditor = Browser::new(&pool).await;
    auditor.sign_in("aud", GOOD_PASSWORD).await;

    let csrf = auditor.get("/activity").await.csrf_token();
    let page = auditor
        .post(
            "/activity/views",
            &[
                ("csrf_token", &csrf),
                ("name", "Everyone's"),
                ("state", "c=action"),
                ("shared", "1"),
            ],
        )
        .await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);
    // A personal one is fine: auditors view, and their own views are theirs.
    let page = auditor
        .post(
            "/activity/views",
            &[
                ("csrf_token", &csrf),
                ("name", "Mine"),
                ("state", "c=action"),
            ],
        )
        .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER);

    let (_, mut admin) = admin_browser(&pool, "ada").await;
    let csrf = admin.get("/activity").await.csrf_token();
    let page = admin
        .post(
            "/activity/views",
            &[
                ("csrf_token", &csrf),
                ("name", "Sign-ins"),
                (
                    "state",
                    "c=occurred_at&c=action&f=action.starts_with&v=auth.",
                ),
                ("shared", "1"),
                ("make_default", "1"),
            ],
        )
        .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER);
    // The auditor now sees the shared view in the menu and opens on it.
    let page = auditor.get("/activity").await;
    assert!(page.body.contains("Sign-ins (shared)"));
    assert!(
        page.body.contains("Action starts with auth.")
            || page.body.contains("What starts with auth.")
    );
    // ...but can't change it.
    let shared = sqlx::query_scalar!("SELECT pkid FROM list_views WHERE name = 'Sign-ins'")
        .fetch_one(&pool)
        .await
        .unwrap();
    let csrf = auditor.get("/activity").await.csrf_token();
    let page = auditor
        .post(
            &format!("/activity/views/{shared}"),
            &[("csrf_token", &csrf), ("action", "archive")],
        )
        .await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);
}

#[sqlx::test]
async fn exports_follow_the_view_and_are_logged(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    for name in ["zed", "zara", "bo"] {
        add_user(&mut tx, name).await;
    }
    sqlx::query!(
        "UPDATE users SET display_name = '=HYPERLINK(\"http://x\")' WHERE login_name = 'zara'"
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let (ada, mut admin) = admin_browser(&pool, "ada").await;

    let page = admin
        .get("/admin/users/export/csv?c=login_name&c=display_name&s=login_name&f=login_name.starts_with&v=z")
        .await;
    assert_eq!(page.status, StatusCode::OK);
    assert_eq!(
        page.content_type.as_deref(),
        Some("text/csv; charset=utf-8")
    );
    assert_eq!(
        page.body,
        "Login name,Name\nzara,\"'=HYPERLINK(\"\"http://x\"\")\"\nzed,Zed\n"
    );

    let page = admin.get("/admin/users/export/xlsx?c=login_name").await;
    assert_eq!(page.status, StatusCode::OK);
    assert_eq!(&page.bytes[..2], b"PK");

    assert_eq!(
        admin.get("/admin/users/export/pdf").await.status,
        StatusCode::BAD_REQUEST
    );

    let logged = sqlx::query!(
        "SELECT action, changes FROM audit_events
          WHERE actor_user_id = $1 AND action LIKE 'export.%' ORDER BY pkid",
        ada
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(logged.len(), 2);
    assert_eq!(logged[0].action, "export.csv");
    let details = logged[0].changes.as_ref().unwrap();
    assert_eq!(details["list"], "users");
    assert_eq!(details["rows"], 2);
    assert_eq!(
        details["columns"],
        serde_json::json!(["login_name", "display_name"])
    );
    assert_eq!(details["filters"][0]["op"], "starts_with");
    assert_eq!(logged[1].action, "export.xlsx");

    // An export keeps the viewer's access: an auditor's Activity export has no calendar rows.
    let mut tx = audit_tx(&pool).await;
    let calendar =
        sqlx::query_scalar!("INSERT INTO calendars (name) VALUES ('Main') RETURNING pkid")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    sqlx::query!(
        "INSERT INTO audit_events (calendar_id, action) VALUES ($1, 'videos.update')",
        calendar
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let aud = add_user(&mut tx, "aud").await;
    add_system_role(&mut tx, aud, "auditor").await;
    tx.commit().await.unwrap();
    let mut auditor = Browser::new(&pool).await;
    auditor.sign_in("aud", GOOD_PASSWORD).await;
    let page = auditor.get("/activity/export/csv?c=action").await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("users.insert"));
    assert!(!page.body.contains("videos.update"));
    let page = admin.get("/activity/export/csv?c=action").await;
    assert!(page.body.contains("videos.update"));
}

// ===== The database's own rules for saved views =====

async fn a_view(
    conn: &mut sqlx::PgConnection,
    owner: Option<Uuid>,
    name: &str,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar!(
        "INSERT INTO list_views (owner_user_id, list_code, name, columns) VALUES ($1, 'users', $2, '{login_name}')
         RETURNING pkid",
        owner,
        name
    )
    .fetch_one(conn)
    .await
}

#[sqlx::test]
async fn view_names_are_unique_per_owner_and_shared_views_count_as_one(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let sam = add_user(&mut tx, "sam").await;
    let bo = add_user(&mut tx, "bo").await;
    a_view(&mut tx, Some(sam), "Mine").await.unwrap();
    a_view(&mut tx, Some(bo), "Mine").await.unwrap();
    a_view(&mut tx, None, "Mine").await.unwrap();
    tx.commit().await.unwrap();

    let mut tx = audit_tx(&pool).await;
    assert!(refusal(a_view(&mut tx, Some(sam), "MINE").await).contains("list_views_name_unique"));
    let mut tx = audit_tx(&pool).await;
    assert!(refusal(a_view(&mut tx, None, "mine").await).contains("list_views_name_unique"));
}

#[sqlx::test]
async fn one_default_per_owner_and_none_archived(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let a = a_view(&mut tx, None, "A").await.unwrap();
    let b = a_view(&mut tx, None, "B").await.unwrap();
    sqlx::query!("UPDATE list_views SET is_default = TRUE WHERE pkid = $1", a)
        .execute(&mut *tx)
        .await
        .unwrap();
    let second = sqlx::query!("UPDATE list_views SET is_default = TRUE WHERE pkid = $1", b)
        .execute(&mut *tx)
        .await;
    assert!(refusal(second).contains("list_views_one_default"));

    let mut tx = audit_tx(&pool).await;
    let c = a_view(&mut tx, None, "C").await.unwrap();
    let archived_default = sqlx::query!(
        "UPDATE list_views SET is_default = TRUE, archived_at = now() WHERE pkid = $1",
        c
    )
    .execute(&mut *tx)
    .await;
    assert!(refusal(archived_default).contains("list_views_archived_not_default"));
}

#[sqlx::test]
async fn views_hold_only_well_formed_keys_and_filters(pool: PgPool) {
    let bad_columns = [
        "{}",
        "{login_name,login_name}",
        "{\"login name\"}",
        "{NULL}",
        "{\"x); DROP TABLE users; --\"}",
    ];
    for columns in bad_columns {
        let mut tx = audit_tx(&pool).await;
        let result = sqlx::query!(
            "INSERT INTO list_views (list_code, name, columns) VALUES ('users', 'x', $1::text::text[])",
            columns
        )
        .execute(&mut *tx)
        .await;
        assert!(
            refusal(result).contains("list_views_columns_ok"),
            "{columns}"
        );
    }
    let mut tx = audit_tx(&pool).await;
    let sorts = sqlx::query!(
        "INSERT INTO list_views (list_code, name, columns, sort_keys, sort_desc)
         VALUES ('users', 'x', '{login_name}', '{login_name}', '{}')"
    )
    .execute(&mut *tx)
    .await;
    assert!(refusal(sorts).contains("list_views_sort_ok"));

    let mut tx = audit_tx(&pool).await;
    let unknown_list = sqlx::query!(
        "INSERT INTO list_views (list_code, name, columns) VALUES ('secrets', 'x', '{a}')"
    )
    .execute(&mut *tx)
    .await;
    assert!(refusal(unknown_list).contains("list_views_list_code_fkey"));

    let mut tx = audit_tx(&pool).await;
    let view = a_view(&mut tx, None, "V").await.unwrap();
    tx.commit().await.unwrap();
    for (op, vals) in [
        ("between", "{a}"),
        ("is_empty", "{a}"),
        ("eq", "{}"),
        ("eq", "{NULL}"),
        ("in", "{}"),
    ] {
        let mut tx = audit_tx(&pool).await;
        let result = sqlx::query!(
            "INSERT INTO list_view_filters (view_id, position, column_key, op, vals)
             VALUES ($1, 0, 'login_name', $2, $3::text::text[])",
            view,
            op,
            vals
        )
        .execute(&mut *tx)
        .await;
        assert!(
            refusal(result).contains("list_view_filters_vals_ok"),
            "{op} {vals}"
        );
    }
    let mut tx = audit_tx(&pool).await;
    let bad_op = sqlx::query!(
        "INSERT INTO list_view_filters (view_id, position, column_key, op) VALUES ($1, 0, 'login_name', 'like')",
        view
    )
    .execute(&mut *tx)
    .await;
    assert!(refusal(bad_op).contains("list_view_filters_op_check"));
}

#[sqlx::test]
async fn saved_views_are_never_deleted(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let view = a_view(&mut tx, None, "V").await.unwrap();
    tx.commit().await.unwrap();
    let mut tx = audit_tx(&pool).await;
    let deleted = sqlx::query!("DELETE FROM list_views WHERE pkid = $1", view)
        .execute(&mut *tx)
        .await;
    assert!(refusal(deleted).contains("cannot be deleted"));
    let logged = sqlx::query_scalar!(
        "SELECT count(*) AS \"n!\" FROM audit_events WHERE action = 'list_views.insert' AND object_id = $1",
        view
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(logged, 1);
}
