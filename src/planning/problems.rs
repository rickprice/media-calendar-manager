//! The problems report (`schedule_problems`): what needs someone's attention, problems first,
//! then warnings, each in time order: overdue milestones, videos still in a stage whose
//! deadline has passed, assets not ready in time, publications not uploaded near their upload
//! deadline, releases missing or expiring, appointments that end too late, shoot needs
//! running late, and gear: packages short of what they need, packed gear with a wear or damage
//! report or not Ready, gear not checked out once a shoot starts or not back once it ends;
//! and from the Kdenlive sync (`project_sync`), a project that uses a file outside the NAS file
//! root or can't be read (always warnings).
//! Each row links to its video.
//!
//! It is a view of videos, so it needs the Videos screen on the row's calendar; each other kind
//! of row also needs its own screen there (see [`ROW_SCREENS`]).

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
                             WHEN 'asset_due' THEN 'Asset not ready'
                             WHEN 'upload_due' THEN 'Not uploaded'
                             WHEN 'release_missing' THEN 'Release missing'
                             WHEN 'release_expiring' THEN 'Release expiring'
                             WHEN 'footage_unsourced' THEN 'Footage without a source'
                             WHEN 'appointment_late' THEN 'Appointment ends too late'
                             WHEN 'shoot_need_due' THEN 'Shoot need running late'
                             WHEN 'package_short' THEN 'Package short'
                             WHEN 'gear_has_issue' THEN 'Packed gear has a wear or damage report'
                             WHEN 'gear_not_ready' THEN 'Packed gear not ready'
                             WHEN 'gear_not_checked_out' THEN 'Gear not checked out'
                             WHEN 'gear_not_returned' THEN 'Gear not back'
                             WHEN 'outside_file' THEN 'Kdenlive uses a file outside the NAS'
                             WHEN 'project_unreadable' THEN 'Kdenlive project unreadable'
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
    // The Kdenlive sync's warnings (`project_warnings`) have the same columns.
    from: "(SELECT * FROM schedule_problems UNION ALL SELECT * FROM project_warnings) p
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
        for (problems, screen) in ROW_SCREENS {
            if let Calendars::Only(ids) = viewable(access, screen) {
                qb.push(" AND (p.problem <> ALL(");
                qb.push_bind(problems.iter().map(|p| p.to_string()).collect::<Vec<_>>());
                qb.push(") OR p.calendar_id = ANY(");
                qb.push_bind(ids);
                qb.push("))");
            }
        }
    }
}

/// The kinds of row that need a screen besides Videos, on the row's calendar.
const ROW_SCREENS: [(&[&str], Screen); 7] = [
    (&["milestone_due"], Screen::Milestones),
    (
        &["asset_due", "footage_unsourced", "outside_file"],
        Screen::Assets,
    ),
    (&["upload_due"], Screen::Publications),
    (&["release_missing", "release_expiring"], Screen::Releases),
    (&["appointment_late"], Screen::Appointments),
    (&["shoot_need_due"], Screen::ShootNeeds),
    (
        &[
            "package_short",
            "gear_has_issue",
            "gear_not_ready",
            "gear_not_checked_out",
            "gear_not_returned",
        ],
        Screen::Packages,
    ),
];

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
    fn each_kind_of_row_also_needs_its_own_screen() {
        let cal = Some(Uuid::from_u128(1));
        let everywhere = |screens: &[Screen]| screens.iter().map(|s| row(None, *s)).collect();
        assert_eq!(
            condition(everywhere(&[
                Screen::Videos,
                Screen::Milestones,
                Screen::Assets,
                Screen::Publications,
                Screen::Releases,
                Screen::Appointments,
                Screen::ShootNeeds,
                Screen::Packages,
            ])),
            ""
        );
        // Videos everywhere but nothing else: every other kind of row needs its screen.
        assert_eq!(
            condition(everywhere(&[Screen::Videos, Screen::Assets])),
            " AND (p.problem <> ALL($1) OR p.calendar_id = ANY($2))\
             \x20AND (p.problem <> ALL($3) OR p.calendar_id = ANY($4))\
             \x20AND (p.problem <> ALL($5) OR p.calendar_id = ANY($6))\
             \x20AND (p.problem <> ALL($7) OR p.calendar_id = ANY($8))\
             \x20AND (p.problem <> ALL($9) OR p.calendar_id = ANY($10))\
             \x20AND (p.problem <> ALL($11) OR p.calendar_id = ANY($12))"
        );
        assert_eq!(
            condition(vec![
                row(cal, Screen::Videos),
                row(None, Screen::Milestones),
                row(None, Screen::Assets),
                row(None, Screen::Publications),
                row(cal, Screen::Releases),
                row(None, Screen::Appointments),
                row(None, Screen::ShootNeeds),
                row(None, Screen::Packages),
            ]),
            " AND p.calendar_id = ANY($1) AND (p.problem <> ALL($2) OR p.calendar_id = ANY($3))"
        );
    }
}
