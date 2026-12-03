//! Every database rule from stage 1, proved by making it refuse.

mod common;

use common::*;
use media_calendar_manager::access::{Access, Permission, Scope, Screen, SystemRole};
use password_auth::generate_hash;
use sqlx::PgPool;
use uuid::Uuid;

// ===== Audit context =====

#[sqlx::test]
async fn a_write_without_audit_context_is_refused(pool: PgPool) {
    let msg = refusal(
        sqlx::query!("INSERT INTO groups (name) VALUES ('Editors')")
            .execute(&pool)
            .await,
    );
    assert!(msg.contains("no audit context"), "{msg}");
}

#[sqlx::test]
async fn an_update_without_audit_context_is_refused(pool: PgPool) {
    let msg = refusal(
        sqlx::query!("UPDATE users SET display_name = 'Boss' WHERE login_name = 'admin'")
            .execute(&pool)
            .await,
    );
    assert!(msg.contains("no audit context"), "{msg}");
}

// ===== No deletes =====

/// One live row in every stage-1 table, so a row-level delete trigger has something to refuse.
async fn one_of_everything(pool: &PgPool) {
    let mut tx = audit_tx(pool).await;
    let user = add_user(&mut tx, "sam").await;
    let group = sqlx::query_scalar!("INSERT INTO groups (name) VALUES ('Editors') RETURNING pkid")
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
    let role = sqlx::query_scalar!("INSERT INTO roles (name) VALUES ('Editor') RETURNING pkid")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    sqlx::query!(
        "INSERT INTO role_permissions (role_id, screen_id) SELECT $1, pkid FROM screens WHERE code = 'videos'",
        role
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO company_grants (group_id, role_id, starts_at) VALUES ($1, $2, now())",
        group,
        role
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

const TABLES: [&str; 9] = [
    "users",
    "time_zones",
    "system_roles",
    "groups",
    "group_members",
    "screens",
    "roles",
    "role_permissions",
    "company_grants",
];

#[sqlx::test]
async fn delete_is_refused_on_every_table(pool: PgPool) {
    one_of_everything(&pool).await;
    for table in TABLES {
        // Even inside an audit transaction, and even for the database owner.
        let mut tx = audit_tx(&pool).await;
        let msg = refusal(
            sqlx::query(sqlx::AssertSqlSafe(format!("DELETE FROM {table}")))
                .execute(&mut *tx)
                .await,
        );
        assert!(
            msg.contains(&format!("rows in {table} cannot be deleted")),
            "{table}: {msg}"
        );
    }
}

#[sqlx::test]
async fn truncate_is_refused(pool: PgPool) {
    one_of_everything(&pool).await;
    for table in ["company_grants", "role_permissions"] {
        let msg = refusal(
            sqlx::query(sqlx::AssertSqlSafe(format!("TRUNCATE {table}")))
                .execute(&pool)
                .await,
        );
        assert!(msg.contains("cannot be deleted"), "{table}: {msg}");
    }
}

#[sqlx::test]
async fn every_table_is_audited_and_guarded(pool: PgPool) {
    for table in TABLES {
        let triggers: Vec<String> = sqlx::query_scalar!(
            r#"SELECT tgname AS "name!" FROM pg_trigger
                WHERE tgrelid = $1::text::regclass AND NOT tgisinternal ORDER BY 1"#,
            table
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        for wanted in ["audit", "no_delete", "no_truncate"] {
            assert!(
                triggers.iter().any(|t| t == wanted),
                "{table} lacks {wanted}: {triggers:?}"
            );
        }
    }
}

// ===== The audit log =====

#[sqlx::test]
async fn audit_events_cannot_be_changed_or_removed(pool: PgPool) {
    one_of_everything(&pool).await;
    let msg = refusal(
        sqlx::query!("UPDATE audit_events SET action = 'x.y'")
            .execute(&pool)
            .await,
    );
    assert!(msg.contains("append-only"), "{msg}");
    let msg = refusal(
        sqlx::query!("DELETE FROM audit_events")
            .execute(&pool)
            .await,
    );
    assert!(msg.contains("append-only"), "{msg}");
    let msg = refusal(sqlx::query!("TRUNCATE audit_events").execute(&pool).await);
    assert!(msg.contains("append-only"), "{msg}");
}

#[sqlx::test]
async fn a_change_is_logged_with_who_where_and_what(pool: PgPool) {
    let admin = seeded_admin(&pool).await;
    let meta = meta();
    let mut tx = media_calendar_manager::audit::begin(&pool, Some(admin), &meta)
        .await
        .unwrap();
    let group = sqlx::query_scalar!("INSERT INTO groups (name) VALUES ('Editors') RETURNING pkid")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    sqlx::query!(
        "UPDATE groups SET name = 'Video editors' WHERE pkid = $1",
        group
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let rows = sqlx::query!(
        r#"SELECT action, actor_user_id, object_type, object_id, changes AS "changes!",
                  host(ip_address) AS "ip!", request_id
             FROM audit_events WHERE object_id = $1 ORDER BY pkid"#,
        group
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].action, "groups.insert");
    assert_eq!(
        rows[0].changes["name"],
        serde_json::json!([null, "Editors"])
    );
    assert_eq!(rows[1].action, "groups.update");
    assert_eq!(
        rows[1].changes,
        serde_json::json!({ "name": ["Editors", "Video editors"] })
    );
    for row in &rows {
        assert_eq!(row.actor_user_id, Some(admin));
        assert_eq!(row.object_type.as_deref(), Some("groups"));
        assert_eq!(row.ip, "203.0.113.9");
        assert_eq!(row.request_id, Some(meta.request_id));
    }
}

#[sqlx::test]
async fn passwords_never_reach_the_audit_log(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let user = add_user(&mut tx, "sam").await;
    sqlx::query!(
        "UPDATE users SET password_hash = $2 WHERE pkid = $1",
        user,
        generate_hash("another long passphrase here")
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let logged: Vec<String> = sqlx::query_scalar!(
        r#"SELECT changes::text AS "c!" FROM audit_events WHERE object_id = $1 ORDER BY pkid"#,
        user
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(logged.len(), 2);
    for text in &logged {
        assert!(!text.contains("argon2"), "{text}");
    }
    assert!(
        logged[1].contains(r#""password_hash": ["hidden", "hidden"]"#),
        "{}",
        logged[1]
    );
}

#[sqlx::test]
async fn sign_in_bookkeeping_alone_writes_no_change_row(pool: PgPool) {
    let admin = seeded_admin(&pool).await;
    let before = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM audit_events"#)
        .fetch_one(&pool)
        .await
        .unwrap();
    let mut tx = audit_tx(&pool).await;
    sqlx::query!(
        "UPDATE users SET failed_logins = 3, last_login_at = now(), locked_until = now() WHERE pkid = $1",
        admin
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let after = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM audit_events"#)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(before, after);
}

#[sqlx::test]
async fn the_hash_chain_is_intact_and_shows_tampering(pool: PgPool) {
    one_of_everything(&pool).await;
    let breaks: Vec<Option<i64>> = sqlx::query_scalar!("SELECT pkid FROM audit_chain_breaks()")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert!(breaks.is_empty(), "{breaks:?}");

    // Only an owner who switches the guard off can edit a row, and the chain then shows it.
    let victim = sqlx::query_scalar!(r#"SELECT min(pkid) AS "p!" FROM audit_events"#)
        .fetch_one(&pool)
        .await
        .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    sqlx::query!("ALTER TABLE audit_events DISABLE TRIGGER append_only")
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::query!(
        "UPDATE audit_events SET action = 'groups.update' WHERE pkid = $1",
        victim
    )
    .execute(&mut *conn)
    .await
    .unwrap();
    let breaks: Vec<Option<i64>> = sqlx::query_scalar!("SELECT pkid FROM audit_chain_breaks()")
        .fetch_all(&mut *conn)
        .await
        .unwrap();
    assert_eq!(breaks, vec![Some(victim)]);
}

// ===== Users =====

#[sqlx::test]
async fn only_salted_argon2id_hashes_at_full_cost_are_stored(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let user = add_user(&mut tx, "sam").await;
    tx.commit().await.unwrap();

    let refused = [
        "violet tractor sings at noon",                                   // plain text
        "5f4dcc3b5aa765d61d8327deb882cf99",                               // MD5
        "$argon2i$v=19$m=19456,t=2,p=1$c2FsdHNhbHRzYWx0c2FsdA$aGFzaGhhc2hoYXNoaGFzaGhhc2hoYXNoaGFzaGhhc2g", // wrong variant
        "$argon2id$v=19$m=4096,t=2,p=1$c2FsdHNhbHRzYWx0c2FsdA$aGFzaGhhc2hoYXNoaGFzaGhhc2hoYXNoaGFzaGhhc2g", // too little memory
        "$argon2id$v=19$m=19456,t=1,p=1$c2FsdHNhbHRzYWx0c2FsdA$aGFzaGhhc2hoYXNoaGFzaGhhc2hoYXNoaGFzaGhhc2g", // one pass
        "$argon2id$v=19$m=19456,t=2,p=1$$aGFzaGhhc2hoYXNoaGFzaGhhc2hoYXNoaGFzaGhhc2g", // no salt
    ];
    for hash in refused {
        let mut tx = audit_tx(&pool).await;
        let msg = refusal(
            sqlx::query!(
                "UPDATE users SET password_hash = $2 WHERE pkid = $1",
                user,
                hash
            )
            .execute(&mut *tx)
            .await,
        );
        assert!(
            msg.contains("users_password_is_salted_argon2id"),
            "{hash}: {msg}"
        );
    }
}

#[sqlx::test]
async fn login_names_are_lower_case_and_never_shared_at_once(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let msg = refusal(
        sqlx::query!(
            "INSERT INTO users (login_name, display_name, time_zone_id)
             SELECT 'Sam', 'Sam', pkid FROM time_zones WHERE code = 'UTC'"
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(msg.contains("users_login_name_format"), "{msg}");
    drop(tx);

    let mut tx = audit_tx(&pool).await;
    add_user_between(&mut tx, "sam", days(-100), Some(days(-10))).await;
    // Someone else, or the same person rehired, may take the name after the first period ends...
    add_user_between(&mut tx, "sam", days(-10), None).await;
    tx.commit().await.unwrap();
    // ...but never while it is in use.
    let mut tx = audit_tx(&pool).await;
    let msg = refusal(
        sqlx::query!(
            "INSERT INTO users (login_name, display_name, time_zone_id, started_at)
             SELECT 'sam', 'Other Sam', pkid, now() FROM time_zones WHERE code = 'UTC'"
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(msg.contains("users_login_no_overlap"), "{msg}");
}

#[sqlx::test]
async fn employment_must_end_after_it_starts(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let user = add_user(&mut tx, "sam").await;
    let msg = refusal(
        sqlx::query!(
            "UPDATE users SET ended_at = started_at WHERE pkid = $1",
            user
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(msg.contains("users_dates_ok"), "{msg}");
}

#[sqlx::test]
async fn a_tracked_person_who_cannot_log_in_has_no_password(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let user = add_user(&mut tx, "voiceover").await;
    let msg = refusal(
        sqlx::query!("UPDATE users SET can_login = FALSE WHERE pkid = $1", user)
            .execute(&mut *tx)
            .await,
    );
    assert!(msg.contains("users_no_password_unless_login"), "{msg}");
}

#[sqlx::test]
async fn a_lock_reason_needs_a_lock(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let user = add_user(&mut tx, "sam").await;
    let msg = refusal(
        sqlx::query!(
            "UPDATE users SET locked_reason = 'left laptop open' WHERE pkid = $1",
            user
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(msg.contains("users_lock_reason_needs_lock"), "{msg}");
}

#[sqlx::test]
async fn a_time_zone_must_be_a_real_one(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let user = add_user(&mut tx, "sam").await;
    let msg = refusal(
        sqlx::query!(
            "UPDATE users SET time_zone_id = gen_random_uuid() WHERE pkid = $1",
            user
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(msg.contains("users_time_zone_id_fkey"), "{msg}");
    let toronto =
        sqlx::query_scalar!("SELECT count(*) FROM time_zones WHERE code = 'America/Toronto'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(toronto, Some(1));
}

// ===== Admin and auditor =====

#[sqlx::test]
async fn nobody_is_admin_and_auditor_at_once(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let user = add_user(&mut tx, "sam").await;
    add_system_role(&mut tx, user, "auditor").await;
    let msg = refusal(
        sqlx::query!(
            "INSERT INTO system_roles (user_id, role, starts_at, employment)
             SELECT pkid, 'admin', now(), employment FROM users WHERE pkid = $1",
            user
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(msg.contains("system_roles_one_at_a_time"), "{msg}");
}

#[sqlx::test]
async fn a_role_cannot_start_before_employment(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let user = add_user(&mut tx, "sam").await;
    let msg = refusal(
        sqlx::query!(
            "INSERT INTO system_roles (user_id, role, starts_at, employment)
             SELECT pkid, 'auditor', started_at - interval '1 day', employment FROM users WHERE pkid = $1",
            user
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(msg.contains("system_roles_inside_employment"), "{msg}");
}

#[sqlx::test]
async fn a_role_must_carry_the_real_employment(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let user = add_user(&mut tx, "sam").await;
    let msg = refusal(
        sqlx::query!(
            "INSERT INTO system_roles (user_id, role, starts_at, employment)
             SELECT pkid, 'auditor', started_at, tstzrange('-infinity', NULL) FROM users WHERE pkid = $1",
            user
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(
        msg.contains("system_roles_user_id_employment_fkey"),
        "{msg}"
    );
}

#[sqlx::test]
async fn ending_employment_before_a_role_ends_is_refused(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let user = add_user(&mut tx, "sam").await;
    add_system_role(&mut tx, user, "auditor").await; // open-ended
    let msg = refusal(
        sqlx::query!(
            "UPDATE users SET ended_at = now() + interval '1 day' WHERE pkid = $1",
            user
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(msg.contains("system_roles_inside_employment"), "{msg}");
}

#[sqlx::test]
async fn ending_the_role_first_lets_employment_end(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let user = add_user(&mut tx, "sam").await;
    add_system_role(&mut tx, user, "auditor").await;
    sqlx::query!(
        "UPDATE system_roles SET ends_at = now() + interval '1 day' WHERE user_id = $1",
        user
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query!(
        "UPDATE users SET ended_at = now() + interval '1 day' WHERE pkid = $1",
        user
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let copy = sqlx::query_scalar!(
        r#"SELECT upper(employment) AS "end!" FROM system_roles WHERE user_id = $1"#,
        user
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    // The copied range followed the user's new end date.
    assert!(copy > days(0) && copy < days(2));
    tx.commit().await.unwrap();
}

// ===== Groups, roles and grants =====

#[sqlx::test]
async fn membership_is_inside_employment_and_never_twice_at_once(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let user = add_user(&mut tx, "sam").await;
    let group = sqlx::query_scalar!("INSERT INTO groups (name) VALUES ('Editors') RETURNING pkid")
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
    tx.commit().await.unwrap();

    let mut tx = audit_tx(&pool).await;
    let msg = refusal(
        sqlx::query!(
            "INSERT INTO group_members (group_id, user_id, starts_at, employment)
             SELECT $1, pkid, now(), employment FROM users WHERE pkid = $2",
            group,
            user
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(msg.contains("group_members_no_overlap"), "{msg}");
    drop(tx);

    let mut tx = audit_tx(&pool).await;
    let msg = refusal(
        sqlx::query!(
            "INSERT INTO group_members (group_id, user_id, starts_at, employment)
             SELECT $1, pkid, started_at - interval '1 hour', employment FROM users WHERE pkid = $2",
            group,
            user
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(msg.contains("group_members_inside_employment"), "{msg}");
}

#[sqlx::test]
async fn group_and_role_names_are_unique_among_live_ones(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    sqlx::query!("INSERT INTO groups (name, archived_at) VALUES ('Editors', now())")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query!("INSERT INTO groups (name) VALUES ('Editors')")
        .execute(&mut *tx)
        .await
        .unwrap();
    let msg = refusal(
        sqlx::query!("INSERT INTO groups (name) VALUES ('EDITORS')")
            .execute(&mut *tx)
            .await,
    );
    assert!(msg.contains("duplicate key"), "{msg}");
    drop(tx);

    let mut tx = audit_tx(&pool).await;
    let msg = refusal(
        sqlx::query!("INSERT INTO roles (name) VALUES ('  ')")
            .execute(&mut *tx)
            .await,
    );
    assert!(msg.contains("roles_name_check"), "{msg}");
}

#[sqlx::test]
async fn a_role_lists_each_screen_once(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let role = sqlx::query_scalar!("INSERT INTO roles (name) VALUES ('Editor') RETURNING pkid")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let add = "INSERT INTO role_permissions (role_id, screen_id) SELECT $1, pkid FROM screens WHERE code = 'videos'";
    sqlx::query(add).bind(role).execute(&mut *tx).await.unwrap();
    let msg = refusal(sqlx::query(add).bind(role).execute(&mut *tx).await);
    assert!(msg.contains("duplicate key"), "{msg}");
}

#[sqlx::test]
async fn the_same_grant_twice_at_once_is_refused(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let group = sqlx::query_scalar!("INSERT INTO groups (name) VALUES ('Editors') RETURNING pkid")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let role = sqlx::query_scalar!("INSERT INTO roles (name) VALUES ('Editor') RETURNING pkid")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    sqlx::query!(
        "INSERT INTO company_grants (group_id, role_id, starts_at, ends_at)
         VALUES ($1, $2, now(), now() + interval '30 days')",
        group,
        role
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    // Back to back is fine: periods are half-open.
    sqlx::query!(
        "INSERT INTO company_grants (group_id, role_id, starts_at)
         VALUES ($1, $2, now() + interval '30 days')",
        group,
        role
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let msg = refusal(
        sqlx::query!(
            "INSERT INTO company_grants (group_id, role_id, starts_at) VALUES ($1, $2, now() + interval '1 day')",
            group,
            role
        )
        .execute(&mut *tx)
        .await,
    );
    assert!(msg.contains("company_grants_no_overlap"), "{msg}");
}

// ===== Never lock the company out =====

async fn commit_refusal(pool: &PgPool, sql: &'static str, admin: Uuid) -> String {
    let mut tx = audit_tx(pool).await;
    sqlx::query(sql)
        .bind(admin)
        .execute(&mut *tx)
        .await
        .unwrap();
    refusal(tx.commit().await)
}

#[sqlx::test]
async fn the_last_admin_cannot_be_locked_disabled_or_given_an_end(pool: PgPool) {
    let admin = seeded_admin(&pool).await;
    for sql in [
        "UPDATE users SET locked_at = now() WHERE pkid = $1",
        "UPDATE users SET can_login = FALSE, password_hash = NULL WHERE pkid = $1",
        // Even far ahead: the company would lock itself out when the day came.
        "UPDATE system_roles SET ends_at = now() + interval '1 year' WHERE user_id = $1",
    ] {
        let msg = commit_refusal(&pool, sql, admin).await;
        assert!(msg.contains("no admin who can sign in"), "{sql}: {msg}");
    }
}

#[sqlx::test]
async fn the_last_admin_cannot_leave_even_after_ending_their_role(pool: PgPool) {
    let admin = seeded_admin(&pool).await;
    let mut tx = audit_tx(&pool).await;
    sqlx::query!(
        "UPDATE system_roles SET ends_at = now() + interval '1 hour' WHERE user_id = $1",
        admin
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query!(
        "UPDATE users SET ended_at = now() + interval '1 hour' WHERE pkid = $1",
        admin
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let msg = refusal(tx.commit().await);
    assert!(msg.contains("no admin who can sign in"), "{msg}");
}

#[sqlx::test]
async fn an_admin_can_hand_over_in_one_transaction(pool: PgPool) {
    let old = seeded_admin(&pool).await;
    let mut tx = audit_tx(&pool).await;
    let new = add_user(&mut tx, "jo").await;
    add_system_role(&mut tx, new, "admin").await;
    sqlx::query!(
        "UPDATE system_roles SET ends_at = now() + interval '1 hour' WHERE user_id = $1",
        old
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query!("UPDATE users SET locked_at = now() WHERE pkid = $1", old)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

// ===== Effective access =====

struct Fixture {
    user: Uuid,
    group: Uuid,
    role: Uuid,
}

/// sam is in Editors; Editors hold the Editor role company-wide; Editor has Videos (view,
/// modify) and Assets (view, insert).
async fn editor(pool: &PgPool) -> Fixture {
    let mut tx = audit_tx(pool).await;
    let user = add_user(&mut tx, "sam").await;
    let group = sqlx::query_scalar!("INSERT INTO groups (name) VALUES ('Editors') RETURNING pkid")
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
    let role = sqlx::query_scalar!("INSERT INTO roles (name) VALUES ('Editor') RETURNING pkid")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    sqlx::query!(
        "INSERT INTO role_permissions (role_id, screen_id, can_modify)
         SELECT $1, pkid, TRUE FROM screens WHERE code = 'videos'",
        role
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO role_permissions (role_id, screen_id, can_insert)
         SELECT $1, pkid, TRUE FROM screens WHERE code = 'assets'",
        role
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
    Fixture { user, group, role }
}

async fn access(pool: &PgPool, user: Uuid) -> Access {
    let mut conn = pool.acquire().await.unwrap();
    Access::load(&mut conn, user).await.unwrap()
}

async fn run(pool: &PgPool, sql: &'static str, id: Uuid) {
    let mut tx = audit_tx(pool).await;
    sqlx::query(sql).bind(id).execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
}

#[sqlx::test]
async fn an_admin_can_do_everything_everywhere(pool: PgPool) {
    let a = access(&pool, seeded_admin(&pool).await).await;
    assert_eq!(a.system_role, Some(SystemRole::Admin));
    assert!(a.require_admin().is_ok());
    for screen in Screen::ALL {
        for permission in [
            Permission::View,
            Permission::Insert,
            Permission::Modify,
            Permission::Delete,
        ] {
            assert!(
                a.allows(screen, permission, Scope::Calendar(Uuid::new_v4())),
                "{screen:?}"
            );
        }
    }
}

#[sqlx::test]
async fn a_grant_gives_exactly_what_the_role_lists(pool: PgPool) {
    let f = editor(&pool).await;
    let a = access(&pool, f.user).await;
    assert_eq!(a.system_role, None);
    assert!(a.require_admin().is_err());
    let anywhere = Scope::Calendar(Uuid::new_v4());
    assert!(a.allows(Screen::Videos, Permission::View, anywhere));
    assert!(a.allows(Screen::Videos, Permission::Modify, anywhere));
    assert!(!a.allows(Screen::Videos, Permission::Insert, anywhere));
    assert!(!a.allows(Screen::Videos, Permission::Delete, anywhere));
    assert!(a.allows(Screen::Assets, Permission::Insert, anywhere));
    assert!(!a.allows(Screen::Assets, Permission::Modify, anywhere));
    assert!(!a.allows(Screen::Equipment, Permission::View, Scope::Company));
    assert_eq!(a.viewable_screens(), vec![Screen::Videos, Screen::Assets]);
}

#[sqlx::test]
async fn two_roles_add_up(pool: PgPool) {
    let f = editor(&pool).await;
    let mut tx = audit_tx(&pool).await;
    let archivist =
        sqlx::query_scalar!("INSERT INTO roles (name) VALUES ('Archivist') RETURNING pkid")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    sqlx::query!(
        "INSERT INTO role_permissions (role_id, screen_id, can_delete)
         SELECT $1, pkid, TRUE FROM screens WHERE code = 'videos'",
        archivist
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO company_grants (group_id, role_id, starts_at) VALUES ($1, $2, now() - interval '1 hour')",
        f.group,
        archivist
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let a = access(&pool, f.user).await;
    assert!(a.allows(Screen::Videos, Permission::Modify, Scope::Company));
    assert!(a.allows(Screen::Videos, Permission::Delete, Scope::Company));
}

#[sqlx::test]
async fn an_ended_membership_gives_nothing(pool: PgPool) {
    let f = editor(&pool).await;
    run(
        &pool,
        "UPDATE group_members SET ends_at = now() WHERE user_id = $1",
        f.user,
    )
    .await;
    // The row's period ends at the transaction's now(), which is already past.
    assert!(access(&pool, f.user).await.rows.is_empty());
}

#[sqlx::test]
async fn a_grant_that_starts_later_gives_nothing_yet(pool: PgPool) {
    let f = editor(&pool).await;
    run(
        &pool,
        "UPDATE company_grants SET starts_at = now() + interval '1 day' WHERE group_id = $1",
        f.group,
    )
    .await;
    assert!(access(&pool, f.user).await.rows.is_empty());
}

#[sqlx::test]
async fn an_archived_role_group_or_permission_gives_nothing(pool: PgPool) {
    let f = editor(&pool).await;
    run(
        &pool,
        "UPDATE roles SET archived_at = now() WHERE pkid = $1",
        f.role,
    )
    .await;
    assert!(access(&pool, f.user).await.rows.is_empty());
    run(
        &pool,
        "UPDATE roles SET archived_at = NULL WHERE pkid = $1",
        f.role,
    )
    .await;
    assert!(!access(&pool, f.user).await.rows.is_empty());

    run(
        &pool,
        "UPDATE groups SET archived_at = now() WHERE pkid = $1",
        f.group,
    )
    .await;
    assert!(access(&pool, f.user).await.rows.is_empty());
    run(
        &pool,
        "UPDATE groups SET archived_at = NULL WHERE pkid = $1",
        f.group,
    )
    .await;

    run(
        &pool,
        "UPDATE role_permissions SET archived_at = now() WHERE role_id = $1",
        f.role,
    )
    .await;
    assert!(access(&pool, f.user).await.rows.is_empty());
}

#[sqlx::test]
async fn someone_who_has_left_has_no_access(pool: PgPool) {
    let f = editor(&pool).await;
    let mut tx = audit_tx(&pool).await;
    sqlx::query!(
        "UPDATE group_members SET ends_at = now() - interval '1 hour' WHERE user_id = $1",
        f.user
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query!(
        "UPDATE users SET ended_at = now() - interval '1 hour' WHERE pkid = $1",
        f.user
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert!(access(&pool, f.user).await.rows.is_empty());
}

#[sqlx::test]
async fn a_membership_outliving_employment_still_gives_nothing_after_leaving(pool: PgPool) {
    // The schema already refuses this; the view intersects with employment as a second guard.
    let f = editor(&pool).await;
    let mut conn = pool.acquire().await.unwrap();
    let rows = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM effective_access
            WHERE user_id = $1 AND NOT (valid <@ (SELECT employment FROM users WHERE pkid = $1))"#,
        f.user
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    assert_eq!(rows, 0);
}

#[sqlx::test]
async fn every_screen_in_the_code_is_in_the_database_and_back(pool: PgPool) {
    let mut in_db: Vec<String> = sqlx::query_scalar!("SELECT code FROM screens ORDER BY code")
        .fetch_all(&pool)
        .await
        .unwrap();
    let mut in_code: Vec<String> = Screen::ALL.iter().map(|s| s.code().to_string()).collect();
    in_db.sort();
    in_code.sort();
    assert_eq!(in_db, in_code);
}
