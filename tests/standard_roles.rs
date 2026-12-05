//! The standard roles a new installation starts with (migration 0025, docs/roles.md).

use sqlx::PgPool;

/// Every screen has at least one role that can change things on it, and the read-only Viewer
/// sees every screen but the history. A new screen added without a role fails here, as a
/// reminder to give it to the roles that need it (and to docs/roles.md).
#[sqlx::test]
async fn every_screen_is_covered(pool: PgPool) {
    let unworked = sqlx::query_scalar!(
        r#"SELECT s.code AS "code!" FROM screens s
            WHERE s.is_active AND s.code <> 'audit_log'
              AND NOT EXISTS (SELECT 1 FROM role_permissions rp
                                JOIN roles r ON r.pkid = rp.role_id AND r.archived_at IS NULL
                               WHERE rp.screen_id = s.pkid AND rp.archived_at IS NULL
                                 AND (rp.can_insert OR rp.can_modify))
            ORDER BY s.code"#
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert!(
        unworked.is_empty(),
        "no standard role works on: {unworked:?}"
    );

    let viewer_misses = sqlx::query_scalar!(
        r#"SELECT s.code AS "code!" FROM screens s
            WHERE s.is_active AND s.code <> 'audit_log'
              AND NOT EXISTS (SELECT 1 FROM role_permissions rp
                                JOIN roles r ON r.pkid = rp.role_id AND r.name = 'Viewer'
                               WHERE rp.screen_id = s.pkid AND rp.archived_at IS NULL)
            ORDER BY s.code"#
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert!(
        viewer_misses.is_empty(),
        "Viewer can't see: {viewer_misses:?}"
    );

    let viewer_changes = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM role_permissions rp
             JOIN roles r ON r.pkid = rp.role_id AND r.name = 'Viewer'
            WHERE rp.can_insert OR rp.can_modify OR rp.can_delete"#
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(viewer_changes, 0, "Viewer changes nothing");
}

/// The history is for producers (and admins and auditors, who are not screen roles).
#[sqlx::test]
async fn only_producers_read_the_history(pool: PgPool) {
    let roles = sqlx::query_scalar!(
        r#"SELECT r.name AS "name!" FROM roles r
             JOIN role_permissions rp ON rp.role_id = r.pkid AND rp.archived_at IS NULL
             JOIN screens s ON s.pkid = rp.screen_id AND s.code = 'audit_log'
            ORDER BY r.name"#
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(roles, vec!["Producer".to_string()]);
}

/// Every standard role is held company-wide by a starter group, and the groups start empty.
#[sqlx::test]
async fn starter_groups_hold_every_role(pool: PgPool) {
    let ungranted = sqlx::query_scalar!(
        r#"SELECT r.name AS "name!" FROM roles r
            WHERE r.archived_at IS NULL
              AND NOT EXISTS (SELECT 1 FROM company_grants g
                                JOIN groups gr ON gr.pkid = g.group_id AND gr.archived_at IS NULL
                               WHERE g.role_id = r.pkid AND g.ends_at IS NULL)
            ORDER BY r.name"#
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert!(
        ungranted.is_empty(),
        "no starter group holds: {ungranted:?}"
    );

    let members = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM group_members"#)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(members, 0, "starter groups have no members");
}
