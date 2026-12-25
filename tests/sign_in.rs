//! Sign-in decisions, the lockout, sign-in events and the first-admin command, against Postgres.

mod common;

use common::*;
use media_calendar_manager::{
    auth::{self, MAX_FAILED_LOGINS},
    bootstrap::{bootstrap_admin, BootstrapError},
    models::{Credentials, User},
};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

fn creds(login_name: &str, password: &str) -> Credentials {
    Credentials {
        login_name: login_name.to_string(),
        password: password.to_string(),
        meta: meta(),
    }
}

/// The user, when the password alone signs them in.
async fn sign_in(pool: &PgPool, creds: &Credentials) -> Result<Option<User>, sqlx::Error> {
    auth::sign_in(pool, creds).await.map(auth::SignIn::done)
}

async fn sam(pool: &PgPool) -> Uuid {
    let mut tx = audit_tx(pool).await;
    let user = add_user(&mut tx, "sam").await;
    tx.commit().await.unwrap();
    user
}

struct Logged {
    action: String,
    actor: Option<Uuid>,
    user: Option<Uuid>,
    details: Value,
    user_agent: Option<String>,
}

async fn last_event(pool: &PgPool) -> Logged {
    let row = sqlx::query!(
        r#"SELECT action, actor_user_id, object_id, changes AS "changes!", user_agent
             FROM audit_events ORDER BY pkid DESC LIMIT 1"#
    )
    .fetch_one(pool)
    .await
    .unwrap();
    Logged {
        action: row.action,
        actor: row.actor_user_id,
        user: row.object_id,
        details: row.changes,
        user_agent: row.user_agent,
    }
}

async fn run(pool: &PgPool, sql: &'static str, id: Uuid) {
    let mut tx = audit_tx(pool).await;
    sqlx::query(sql).bind(id).execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
}

#[sqlx::test]
async fn the_right_password_signs_in_and_is_logged(pool: PgPool) {
    let user = sam(&pool).await;
    run(
        &pool,
        "UPDATE users SET failed_logins = 2 WHERE pkid = $1",
        user,
    )
    .await;

    let signed_in = sign_in(&pool, &creds("  SAM ", GOOD_PASSWORD))
        .await
        .unwrap();
    assert_eq!(signed_in.map(|u| u.pkid), Some(user));

    let event = last_event(&pool).await;
    assert_eq!(event.action, "auth.login");
    assert_eq!(event.actor, Some(user));
    assert_eq!(event.user_agent.as_deref(), Some("integration-test"));
    let row = sqlx::query!(
        "SELECT failed_logins, last_login_at FROM users WHERE pkid = $1",
        user
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(row.failed_logins, 0);
    assert!(row.last_login_at.is_some());
}

#[sqlx::test]
async fn a_wrong_password_is_refused_counted_and_logged_without_the_password(pool: PgPool) {
    let user = sam(&pool).await;
    assert!(sign_in(&pool, &creds("sam", "not the password at all"))
        .await
        .unwrap()
        .is_none());

    let event = last_event(&pool).await;
    assert_eq!(event.action, "auth.login_failed");
    assert_eq!(event.actor, None);
    assert_eq!(event.user, Some(user));
    assert_eq!(event.details["reason"], "wrong_password");
    assert!(!event.details.to_string().contains("not the password"));
    let failed = sqlx::query_scalar!("SELECT failed_logins FROM users WHERE pkid = $1", user)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(failed, 1);
}

#[sqlx::test]
async fn five_wrong_passwords_lock_sign_in_until_the_lockout_clears(pool: PgPool) {
    let user = sam(&pool).await;
    for _ in 0..MAX_FAILED_LOGINS {
        assert!(sign_in(&pool, &creds("sam", "wrong wrong wrong"))
            .await
            .unwrap()
            .is_none());
    }
    assert_eq!(last_event(&pool).await.action, "auth.lockout");

    // The right password is refused during the lockout.
    assert!(sign_in(&pool, &creds("sam", GOOD_PASSWORD))
        .await
        .unwrap()
        .is_none());
    let event = last_event(&pool).await;
    assert_eq!(event.details["reason"], "temporarily_locked_out");

    // It clears itself: move its end into the past.
    run(
        &pool,
        "UPDATE users SET locked_until = now() - interval '1 second' WHERE pkid = $1",
        user,
    )
    .await;
    assert!(sign_in(&pool, &creds("sam", GOOD_PASSWORD))
        .await
        .unwrap()
        .is_some());
}

#[sqlx::test]
async fn an_unknown_login_name_is_logged_with_no_user(pool: PgPool) {
    assert!(sign_in(&pool, &creds("nobody", GOOD_PASSWORD))
        .await
        .unwrap()
        .is_none());
    let event = last_event(&pool).await;
    assert_eq!(event.action, "auth.login_failed");
    assert_eq!(event.user, None);
    assert_eq!(event.details["reason"], "unknown_login");
    assert_eq!(event.details["login_name"], "nobody");
}

#[sqlx::test]
async fn someone_who_has_left_or_not_yet_started_cannot_sign_in(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let former = add_user_between(&mut tx, "former", days(-30), Some(days(-1))).await;
    let future = add_user_between(&mut tx, "future", days(3), None).await;
    tx.commit().await.unwrap();

    for (login, user) in [("former", former), ("future", future)] {
        assert!(sign_in(&pool, &creds(login, GOOD_PASSWORD))
            .await
            .unwrap()
            .is_none());
        let event = last_event(&pool).await;
        assert_eq!(event.details["reason"], "not_employed_now", "{login}");
        assert_eq!(event.user, Some(user));
    }
}

#[sqlx::test]
async fn an_admin_lock_blocks_sign_in_even_with_the_right_password(pool: PgPool) {
    let user = sam(&pool).await;
    run(
        &pool,
        "UPDATE users SET locked_at = now(), locked_reason = 'lost laptop' WHERE pkid = $1",
        user,
    )
    .await;
    assert!(sign_in(&pool, &creds("sam", GOOD_PASSWORD))
        .await
        .unwrap()
        .is_none());
    assert_eq!(last_event(&pool).await.details["reason"], "locked_by_admin");
}

#[sqlx::test]
async fn a_tracked_person_who_is_not_a_login_account_cannot_sign_in(pool: PgPool) {
    let user = sam(&pool).await;
    run(
        &pool,
        "UPDATE users SET can_login = FALSE, password_hash = NULL WHERE pkid = $1",
        user,
    )
    .await;
    assert!(sign_in(&pool, &creds("sam", GOOD_PASSWORD))
        .await
        .unwrap()
        .is_none());
    assert_eq!(
        last_event(&pool).await.details["reason"],
        "not_login_account"
    );
}

#[sqlx::test]
async fn the_first_admin_cannot_sign_in_before_bootstrap(pool: PgPool) {
    assert!(sign_in(&pool, &creds("admin", "")).await.unwrap().is_none());
    assert_eq!(last_event(&pool).await.details["reason"], "no_password_set");
}

#[sqlx::test]
async fn bootstrap_admin_works_once_and_forces_a_password_change(pool: PgPool) {
    let admin = seeded_admin(&pool).await;
    let password = bootstrap_admin(&pool).await.unwrap();

    let event = last_event(&pool).await;
    assert_eq!(event.action, "auth.bootstrap_admin");
    assert_eq!(event.user, Some(admin));
    assert!(!event.details.to_string().contains(&password));

    let user = sign_in(&pool, &creds("admin", &password))
        .await
        .unwrap()
        .unwrap();
    assert!(user.must_change_password);

    assert!(matches!(
        bootstrap_admin(&pool).await,
        Err(BootstrapError::AlreadyDone)
    ));
}

#[sqlx::test]
async fn every_sign_in_event_keeps_the_hash_chain(pool: PgPool) {
    sam(&pool).await;
    sign_in(&pool, &creds("sam", GOOD_PASSWORD)).await.unwrap();
    sign_in(&pool, &creds("sam", "nope nope nope"))
        .await
        .unwrap();
    sign_in(&pool, &creds("ghost", "nope nope nope"))
        .await
        .unwrap();
    let breaks: Vec<Option<i64>> = sqlx::query_scalar!("SELECT pkid FROM audit_chain_breaks()")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert!(breaks.is_empty());
}
