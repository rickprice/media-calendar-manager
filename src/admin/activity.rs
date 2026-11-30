//! Activity: the audit log as a list, filtered by date, person or object like any other.
//!
//! Who reads which rows (CLAUDE.md rule 4): an admin reads every row; a current auditor reads
//! the rows that belong to no calendar (sign-ins, access, gear, workflows) and those of the
//! calendars listed for them (their auditor calendars give them the History screen there); a
//! role with the History screen reads the rows of the calendars it covers (a company-wide
//! grant covers every calendar's rows).

use sqlx::{Postgres, QueryBuilder};
use uuid::Uuid;

use crate::{
    access::{Access, Screen, SystemRole},
    crud::{
        list::{Column, Kind, ListDef},
        ListResource,
    },
};

pub struct Activity;

static COLUMNS: [Column; 11] = [
    Column {
        key: "occurred_at",
        label: "When",
        sql: "e.occurred_at",
        kind: Kind::Time,
        shown: true,
    },
    Column {
        key: "actor",
        label: "Who",
        sql: "a.display_name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "actor_login",
        label: "Who (login name)",
        sql: "a.login_name",
        kind: Kind::Text,
        shown: false,
    },
    Column {
        key: "action",
        label: "What",
        sql: "e.action",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "object_type",
        label: "Table",
        sql: "e.object_type",
        kind: Kind::Text,
        shown: false,
    },
    Column {
        key: "object_id",
        label: "Row",
        sql: "e.object_id",
        kind: Kind::Text,
        shown: false,
    },
    Column {
        key: "changes",
        label: "Changes",
        sql: "e.changes",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "ip_address",
        label: "IP address",
        sql: "host(e.ip_address)",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "user_agent",
        label: "Browser",
        sql: "e.user_agent",
        kind: Kind::Text,
        shown: false,
    },
    Column {
        key: "request_id",
        label: "Request",
        sql: "e.request_id",
        kind: Kind::Text,
        shown: false,
    },
    Column {
        key: "event_number",
        label: "Number",
        sql: "e.pkid",
        kind: Kind::Int,
        shown: false,
    },
];

static DEF: ListDef = ListDef {
    code: "audit_events",
    title: "Activity",
    from: "audit_events e LEFT JOIN users a ON a.pkid = e.actor_user_id",
    id: "e.pkid",
    // The audit view shows everything, archived rows' history included.
    live: None,
    columns: &COLUMNS,
    sort: &[("occurred_at", true)],
};

/// The calendars a History role covers: None = every calendar (a company-wide grant).
fn history_calendars(access: &Access) -> Option<Vec<Uuid>> {
    let rows: Vec<_> = access
        .rows
        .iter()
        .filter(|r| r.screen == Screen::AuditLog.code() && r.channel_id.is_none())
        .collect();
    if rows.iter().any(|r| r.calendar_id.is_none()) {
        return None;
    }
    Some(rows.iter().filter_map(|r| r.calendar_id).collect())
}

impl ListResource for Activity {
    const PATH: &'static str = "/activity";
    const DEF: &'static ListDef = &DEF;
    const ROW_PAGES: bool = false;

    fn can_view(access: &Access) -> bool {
        access.is_admin()
            || access.system_role == Some(SystemRole::Auditor)
            || access
                .rows
                .iter()
                .any(|r| r.screen == Screen::AuditLog.code())
    }

    fn restrict(access: &Access, qb: &mut QueryBuilder<Postgres>) {
        if access.is_admin() {
            return;
        }
        qb.push(" AND (FALSE");
        if access.system_role == Some(SystemRole::Auditor) {
            qb.push(" OR e.calendar_id IS NULL");
        }
        match history_calendars(access) {
            None => {
                qb.push(" OR e.calendar_id IS NOT NULL");
            }
            Some(calendars) if !calendars.is_empty() => {
                qb.push(" OR e.calendar_id = ANY(");
                qb.push_bind(calendars);
                qb.push(")");
            }
            Some(_) => {}
        }
        qb.push(")");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::AccessRow;

    fn access(role: Option<SystemRole>, rows: Vec<AccessRow>) -> Access {
        Access {
            user_id: Uuid::nil(),
            system_role: role,
            rows,
        }
    }

    fn history(calendar: Option<Uuid>) -> AccessRow {
        AccessRow {
            calendar_id: calendar,
            channel_id: None,
            screen: "audit_log".into(),
            can_insert: false,
            can_modify: false,
            can_delete: false,
        }
    }

    fn condition(a: &Access) -> String {
        let mut qb = QueryBuilder::new("");
        Activity::restrict(a, &mut qb);
        qb.into_string()
    }

    #[test]
    fn admins_read_everything() {
        let a = access(Some(SystemRole::Admin), vec![]);
        assert!(Activity::can_view(&a));
        assert_eq!(condition(&a), "");
    }

    #[test]
    fn auditors_read_the_rows_of_no_calendar() {
        let a = access(Some(SystemRole::Auditor), vec![]);
        assert!(Activity::can_view(&a));
        assert_eq!(condition(&a), " AND (FALSE OR e.calendar_id IS NULL)");
    }

    #[test]
    fn a_company_wide_history_role_reads_every_calendar_but_not_the_rest() {
        let a = access(None, vec![history(None)]);
        assert!(Activity::can_view(&a));
        assert_eq!(condition(&a), " AND (FALSE OR e.calendar_id IS NOT NULL)");
    }

    #[test]
    fn a_calendar_history_role_reads_that_calendar() {
        let a = access(None, vec![history(Some(Uuid::from_u128(7)))]);
        assert_eq!(condition(&a), " AND (FALSE OR e.calendar_id = ANY($1))");
    }

    #[test]
    fn nobody_else_opens_it() {
        let a = access(None, vec![]);
        assert!(!Activity::can_view(&a));
        assert_eq!(condition(&a), " AND (FALSE)");
    }
}
