//! The problems report (`schedule_problems`): what needs someone's attention, problems first,
//! then warnings, each in time order. Stage 4 brings the video rows: overdue milestones and
//! videos still in a stage whose deadline has passed. Each row links to its video.
//!
//! It is a view of videos, so it needs the Videos screen on the row's calendar; milestone rows
//! also need the Milestones screen there.

use sqlx::{Postgres, QueryBuilder};

use super::{can_open, viewable};
use crate::{
    access::{Access, Calendars, Screen},
    crud::{
        list::{Column, Kind, ListDef},
        ListResource,
    },
};

pub struct Problems;

static COLUMNS: [Column; 6] = [
    Column {
        key: "severity",
        label: "Severity",
        sql: "initcap(p.severity)",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "at",
        label: "When",
        sql: "p.at",
        kind: Kind::Time,
        shown: true,
    },
    Column {
        key: "problem",
        label: "What",
        sql: "CASE p.problem WHEN 'milestone_due' THEN 'Milestone due'
                             WHEN 'stage_due' THEN 'Stage running late'
                             ELSE p.problem END",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "label",
        label: "Item",
        sql: "p.label",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "video",
        label: "Video",
        sql: "v.working_title",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "calendar",
        label: "Calendar",
        sql: "c.name",
        kind: Kind::Text,
        shown: false,
    },
];

static DEF: ListDef = ListDef {
    code: "schedule_problems",
    title: "Problems",
    from: "schedule_problems p
           JOIN videos v ON v.pkid = p.video_id
           JOIN series s ON s.pkid = v.series_id
           JOIN calendars c ON c.pkid = p.calendar_id",
    id: "p.video_id",
    live: Some("s.archived_at IS NULL AND c.archived_at IS NULL"),
    columns: &COLUMNS,
    // 'Problem' sorts before 'Warning'.
    sort: &[("severity", false), ("at", false)],
};

impl ListResource for Problems {
    const PATH: &'static str = "/problems";
    const DEF: &'static ListDef = &DEF;
    const ROW_BASE: &'static str = "/videos";

    fn can_view(access: &Access) -> bool {
        can_open(access, Screen::Videos)
    }

    fn restrict(access: &Access, qb: &mut QueryBuilder<Postgres>) {
        viewable(access, Screen::Videos).restrict("p.calendar_id", qb);
        if let Calendars::Only(ids) = viewable(access, Screen::Milestones) {
            qb.push(" AND (p.problem <> 'milestone_due' OR p.calendar_id = ANY(");
            qb.push_bind(ids);
            qb.push("))");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::AccessRow;
    use uuid::Uuid;

    fn row(calendar: Option<Uuid>, screen: Screen) -> AccessRow {
        AccessRow {
            calendar_id: calendar,
            channel_id: None,
            screen: screen.code().to_string(),
            can_insert: false,
            can_modify: false,
            can_delete: false,
        }
    }

    fn condition(rows: Vec<AccessRow>) -> String {
        let access = Access {
            user_id: Uuid::nil(),
            system_role: None,
            rows,
        };
        let mut qb = QueryBuilder::new("");
        Problems::restrict(&access, &mut qb);
        qb.into_string()
    }

    #[test]
    fn milestone_rows_also_need_the_milestones_screen() {
        let cal = Some(Uuid::from_u128(1));
        assert_eq!(
            condition(vec![
                row(None, Screen::Videos),
                row(None, Screen::Milestones)
            ]),
            ""
        );
        assert_eq!(
            condition(vec![row(cal, Screen::Videos)]),
            " AND p.calendar_id = ANY($1) AND (p.problem <> 'milestone_due' OR p.calendar_id = ANY($2))"
        );
    }
}
