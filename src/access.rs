//! The one access check: may this user do this, on this screen, here, right now?
//!
//! [`Access::load`] reads the user's current rows from `effective_access` once per request
//! (one indexed query); every [`Access::require`] after that is a lookup in memory. Nothing is
//! cached between requests, so an ended role, membership or user stops working on the next click.

use sqlx::PgConnection;
use uuid::Uuid;

use crate::error::AppError;

/// One area of the app, matching a row of the `screens` table by its code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Screen {
    Series,
    Videos,
    Segments,
    Assets,
    FoundFiles,
    Publications,
    Milestones,
    Appointments,
    CalendarSync,
    ShootNeeds,
    Packages,
    Templates,
    Releases,
    AuditLog,
    Equipment,
    Kits,
    Crews,
    Resources,
    Vendors,
    Talent,
    Locations,
    Workflows,
}

impl Screen {
    pub const ALL: [Screen; 22] = [
        Screen::Series,
        Screen::Videos,
        Screen::Segments,
        Screen::Assets,
        Screen::FoundFiles,
        Screen::Publications,
        Screen::Milestones,
        Screen::Appointments,
        Screen::CalendarSync,
        Screen::ShootNeeds,
        Screen::Packages,
        Screen::Templates,
        Screen::Releases,
        Screen::AuditLog,
        Screen::Equipment,
        Screen::Kits,
        Screen::Crews,
        Screen::Resources,
        Screen::Vendors,
        Screen::Talent,
        Screen::Locations,
        Screen::Workflows,
    ];

    /// The name people see, as in the `screens` table.
    pub fn label(self) -> &'static str {
        match self {
            Screen::Series => "Series",
            Screen::Videos => "Videos",
            Screen::Segments => "Rundown",
            Screen::Assets => "Assets",
            Screen::FoundFiles => "Found files",
            Screen::Publications => "Publishing",
            Screen::Milestones => "Milestones",
            Screen::Appointments => "Appointments",
            Screen::CalendarSync => "Calendar sync",
            Screen::ShootNeeds => "Shoot needs",
            Screen::Packages => "Packing",
            Screen::Templates => "Templates",
            Screen::Releases => "Releases",
            Screen::AuditLog => "History",
            Screen::Equipment => "Equipment",
            Screen::Kits => "Kits",
            Screen::Crews => "Crews",
            Screen::Resources => "Rooms and studios",
            Screen::Vendors => "Vendors",
            Screen::Talent => "Talent",
            Screen::Locations => "Locations",
            Screen::Workflows => "Workflows",
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Screen::Series => "series",
            Screen::Videos => "videos",
            Screen::Segments => "segments",
            Screen::Assets => "assets",
            Screen::FoundFiles => "found_files",
            Screen::Publications => "publications",
            Screen::Milestones => "milestones",
            Screen::Appointments => "appointments",
            Screen::CalendarSync => "calendar_sync",
            Screen::ShootNeeds => "shoot_needs",
            Screen::Packages => "packages",
            Screen::Templates => "templates",
            Screen::Releases => "releases",
            Screen::AuditLog => "audit_log",
            Screen::Equipment => "equipment",
            Screen::Kits => "kits",
            Screen::Crews => "crews",
            Screen::Resources => "resources",
            Screen::Vendors => "vendors",
            Screen::Talent => "talent",
            Screen::Locations => "locations",
            Screen::Workflows => "workflows",
        }
    }
}

/// What the user wants to do. Delete means archive: nothing is ever deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permission {
    View,
    Insert,
    Modify,
    Delete,
}

/// Where the thing being touched lives. Take the calendar and channel from the row being
/// touched, as stored in the database, never from the request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// Company-wide screens (gear, crews, workflows) and anything that belongs to no calendar.
    Company,
    Calendar(Uuid),
    Channel {
        calendar_id: Uuid,
        channel_id: Uuid,
    },
}

/// The user's admin or auditor assignment, if one is current.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemRole {
    Admin,
    Auditor,
}

/// One row of the user's current access, added up over all their roles at that place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessRow {
    /// None = everywhere.
    pub calendar_id: Option<Uuid>,
    /// None = the whole calendar (or everywhere).
    pub channel_id: Option<Uuid>,
    pub screen: String,
    pub can_insert: bool,
    pub can_modify: bool,
    pub can_delete: bool,
}

impl AccessRow {
    fn covers(&self, scope: Scope) -> bool {
        match (self.calendar_id, self.channel_id, scope) {
            (None, _, _) => true,
            (Some(_), _, Scope::Company) => false,
            (Some(cal), None, Scope::Calendar(c)) => cal == c,
            (Some(cal), None, Scope::Channel { calendar_id, .. }) => cal == calendar_id,
            (Some(_), Some(_), Scope::Calendar(_)) => false,
            (Some(_), Some(ch), Scope::Channel { channel_id, .. }) => ch == channel_id,
        }
    }

    fn gives(&self, permission: Permission) -> bool {
        match permission {
            Permission::View => true, // having the row is the view permission
            Permission::Insert => self.can_insert,
            Permission::Modify => self.can_modify,
            Permission::Delete => self.can_delete,
        }
    }
}

/// Where a calendar screen's permission holds, from [`Access::calendars`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Calendars {
    All,
    Only(Vec<Uuid>),
}

impl Calendars {
    pub fn is_empty(&self) -> bool {
        matches!(self, Calendars::Only(ids) if ids.is_empty())
    }

    pub fn contains(&self, calendar_id: Uuid) -> bool {
        match self {
            Calendars::All => true,
            Calendars::Only(ids) => ids.contains(&calendar_id),
        }
    }

    /// Pushes `" AND <column> = ANY(...)"` (nothing for every calendar, FALSE for none).
    pub fn restrict(&self, column: &str, qb: &mut sqlx::QueryBuilder<sqlx::Postgres>) {
        if let Calendars::Only(ids) = self {
            qb.push(format!(" AND {column} = ANY("));
            qb.push_bind(ids.clone());
            qb.push(")");
        }
    }
}

/// Where a screen's permission holds, counting channel rows too: whole calendars (or every
/// one), plus single channels. Publishing is the screen a channel grant opens (Q12).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reach {
    pub calendars: Calendars,
    pub channels: Vec<Uuid>,
}

impl Reach {
    pub fn is_empty(&self) -> bool {
        self.calendars.is_empty() && self.channels.is_empty()
    }

    pub fn covers(&self, calendar_id: Uuid, channel_id: Uuid) -> bool {
        self.calendars.contains(calendar_id) || self.channels.contains(&channel_id)
    }

    /// Pushes `" AND (<calendar> = ANY(...) OR <channel> = ANY(...))"` (nothing for everywhere).
    pub fn restrict(
        &self,
        calendar_column: &str,
        channel_column: &str,
        qb: &mut sqlx::QueryBuilder<sqlx::Postgres>,
    ) {
        if let Calendars::Only(ids) = &self.calendars {
            qb.push(format!(" AND ({calendar_column} = ANY("));
            qb.push_bind(ids.clone());
            qb.push(format!(") OR {channel_column} = ANY("));
            qb.push_bind(self.channels.clone());
            qb.push("))");
        }
    }
}

/// What one user may do right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Access {
    pub user_id: Uuid,
    pub system_role: Option<SystemRole>,
    pub rows: Vec<AccessRow>,
}

impl Access {
    /// Loads the user's access as it stands at the database's now(). A user whose employment
    /// doesn't cover now gets nothing, because every `effective_access` row is cut to employment.
    pub async fn load(conn: &mut PgConnection, user_id: Uuid) -> Result<Self, sqlx::Error> {
        let rows = sqlx::query_as!(
            AccessRow,
            r#"SELECT calendar_id, channel_id, screen AS "screen!",
                      bool_or(can_insert) AS "can_insert!",
                      bool_or(can_modify) AS "can_modify!",
                      bool_or(can_delete) AS "can_delete!"
                 FROM effective_access
                WHERE user_id = $1 AND valid @> now()
                GROUP BY calendar_id, channel_id, screen"#,
            user_id
        )
        .fetch_all(&mut *conn)
        .await?;

        let role = sqlx::query_scalar!(
            "SELECT role FROM system_roles
              WHERE user_id = $1
                AND tstzrange(starts_at, ends_at, '[)') * employment @> now()",
            user_id
        )
        .fetch_optional(&mut *conn)
        .await?;

        let system_role = match role.as_deref() {
            Some("admin") => Some(SystemRole::Admin),
            Some("auditor") => Some(SystemRole::Auditor),
            _ => None,
        };

        Ok(Self {
            user_id,
            system_role,
            rows,
        })
    }

    /// True when any of the user's current roles gives `permission` on `screen` at `scope`.
    pub fn allows(&self, screen: Screen, permission: Permission, scope: Scope) -> bool {
        self.rows
            .iter()
            .any(|row| row.screen == screen.code() && row.covers(scope) && row.gives(permission))
    }

    /// The check every handler calls before it reads or writes content.
    pub fn require(
        &self,
        screen: Screen,
        permission: Permission,
        scope: Scope,
    ) -> Result<(), AppError> {
        if self.allows(screen, permission, scope) {
            Ok(())
        } else {
            Err(AppError::Forbidden)
        }
    }

    pub fn is_admin(&self) -> bool {
        self.system_role == Some(SystemRole::Admin)
    }

    /// For admin-only actions: users, calendars, channels, groups, roles and grants.
    pub fn require_admin(&self) -> Result<(), AppError> {
        if self.is_admin() {
            Ok(())
        } else {
            Err(AppError::Forbidden)
        }
    }

    /// The calendars where `permission` on `screen` holds for the whole calendar: every one (a
    /// company-wide row) or just these. Channel rows don't count: they cover one channel, not
    /// the calendar's videos. List pages put this in their SQL, so hidden rows are never loaded.
    pub fn calendars(&self, screen: Screen, permission: Permission) -> Calendars {
        let rows = self.rows.iter().filter(|row| {
            row.screen == screen.code() && row.channel_id.is_none() && row.gives(permission)
        });
        let mut only = Vec::new();
        for row in rows {
            match row.calendar_id {
                None => return Calendars::All,
                Some(id) if !only.contains(&id) => only.push(id),
                Some(_) => {}
            }
        }
        Calendars::Only(only)
    }

    /// Where `permission` on `screen` holds: whole calendars as [`Access::calendars`], plus the
    /// channels of channel rows.
    pub fn reach(&self, screen: Screen, permission: Permission) -> Reach {
        let mut channels = Vec::new();
        for row in &self.rows {
            if let (Some(_), Some(ch)) = (row.calendar_id, row.channel_id) {
                if row.screen == screen.code() && row.gives(permission) && !channels.contains(&ch) {
                    channels.push(ch);
                }
            }
        }
        Reach {
            calendars: self.calendars(screen, permission),
            channels,
        }
    }

    /// The screens the user can open anywhere, in the `Screen::ALL` order.
    pub fn viewable_screens(&self) -> Vec<Screen> {
        Screen::ALL
            .into_iter()
            .filter(|screen| self.rows.iter().any(|row| row.screen == screen.code()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(
        calendar: Option<Uuid>,
        channel: Option<Uuid>,
        screen: Screen,
        ins: bool,
        modi: bool,
        del: bool,
    ) -> AccessRow {
        AccessRow {
            calendar_id: calendar,
            channel_id: channel,
            screen: screen.code().to_string(),
            can_insert: ins,
            can_modify: modi,
            can_delete: del,
        }
    }

    fn access(rows: Vec<AccessRow>) -> Access {
        Access {
            user_id: Uuid::nil(),
            system_role: None,
            rows,
        }
    }

    const CAL_A: Uuid = Uuid::from_u128(0xA);
    const CAL_B: Uuid = Uuid::from_u128(0xB);
    const CH_1: Uuid = Uuid::from_u128(0x1);
    const CH_2: Uuid = Uuid::from_u128(0x2);

    fn on_channel(calendar_id: Uuid, channel_id: Uuid) -> Scope {
        Scope::Channel {
            calendar_id,
            channel_id,
        }
    }

    #[test]
    fn nothing_is_allowed_without_rows() {
        let a = access(vec![]);
        for permission in [
            Permission::View,
            Permission::Insert,
            Permission::Modify,
            Permission::Delete,
        ] {
            assert!(!a.allows(Screen::Videos, permission, Scope::Company));
        }
        assert!(a
            .require(Screen::Videos, Permission::View, Scope::Company)
            .is_err());
    }

    #[test]
    fn having_a_row_is_view_and_the_flags_add_the_rest() {
        let a = access(vec![row(None, None, Screen::Assets, true, false, false)]);
        assert!(a.allows(Screen::Assets, Permission::View, Scope::Company));
        assert!(a.allows(Screen::Assets, Permission::Insert, Scope::Company));
        assert!(!a.allows(Screen::Assets, Permission::Modify, Scope::Company));
        assert!(!a.allows(Screen::Assets, Permission::Delete, Scope::Company));
    }

    #[test]
    fn a_row_only_opens_its_own_screen() {
        let a = access(vec![row(None, None, Screen::Assets, true, true, true)]);
        assert!(!a.allows(Screen::Videos, Permission::View, Scope::Company));
    }

    #[test]
    fn a_company_wide_row_covers_every_calendar_and_channel() {
        let a = access(vec![row(None, None, Screen::Videos, false, true, false)]);
        assert!(a.allows(Screen::Videos, Permission::Modify, Scope::Calendar(CAL_A)));
        assert!(a.allows(Screen::Videos, Permission::Modify, on_channel(CAL_B, CH_2)));
    }

    #[test]
    fn a_calendar_row_covers_that_calendar_and_its_channels_only() {
        let a = access(vec![row(
            Some(CAL_A),
            None,
            Screen::Videos,
            false,
            false,
            false,
        )]);
        assert!(a.allows(Screen::Videos, Permission::View, Scope::Calendar(CAL_A)));
        assert!(a.allows(Screen::Videos, Permission::View, on_channel(CAL_A, CH_1)));
        assert!(!a.allows(Screen::Videos, Permission::View, Scope::Calendar(CAL_B)));
        assert!(!a.allows(Screen::Videos, Permission::View, on_channel(CAL_B, CH_2)));
        assert!(!a.allows(Screen::Videos, Permission::View, Scope::Company));
    }

    #[test]
    fn a_channel_row_covers_that_channel_only() {
        let a = access(vec![row(
            Some(CAL_A),
            Some(CH_1),
            Screen::Publications,
            false,
            true,
            false,
        )]);
        assert!(a.allows(
            Screen::Publications,
            Permission::Modify,
            on_channel(CAL_A, CH_1)
        ));
        assert!(!a.allows(
            Screen::Publications,
            Permission::View,
            on_channel(CAL_A, CH_2)
        ));
        assert!(!a.allows(
            Screen::Publications,
            Permission::View,
            Scope::Calendar(CAL_A)
        ));
        assert!(!a.allows(Screen::Publications, Permission::View, Scope::Company));
    }

    #[test]
    fn permissions_from_several_rows_add_up() {
        let a = access(vec![
            row(Some(CAL_A), None, Screen::Assets, true, false, false),
            row(Some(CAL_A), Some(CH_1), Screen::Assets, false, true, false),
        ]);
        assert!(a.allows(Screen::Assets, Permission::Insert, on_channel(CAL_A, CH_1)));
        assert!(a.allows(Screen::Assets, Permission::Modify, on_channel(CAL_A, CH_1)));
        assert!(!a.allows(Screen::Assets, Permission::Modify, on_channel(CAL_A, CH_2)));
    }

    #[test]
    fn only_a_current_admin_passes_require_admin() {
        let mut a = access(vec![]);
        assert!(a.require_admin().is_err());
        a.system_role = Some(SystemRole::Auditor);
        assert!(a.require_admin().is_err());
        a.system_role = Some(SystemRole::Admin);
        assert!(a.require_admin().is_ok());
    }

    #[test]
    fn calendars_lists_where_a_permission_holds_for_the_whole_calendar() {
        let a = access(vec![
            row(Some(CAL_A), None, Screen::Videos, true, false, false),
            row(Some(CAL_B), None, Screen::Videos, false, false, false),
            row(Some(CAL_B), Some(CH_2), Screen::Videos, true, true, true),
        ]);
        assert_eq!(
            a.calendars(Screen::Videos, Permission::View),
            Calendars::Only(vec![CAL_A, CAL_B])
        );
        assert_eq!(
            a.calendars(Screen::Videos, Permission::Insert),
            Calendars::Only(vec![CAL_A])
        );
        assert!(a.calendars(Screen::Videos, Permission::Delete).is_empty());
        assert!(a.calendars(Screen::Series, Permission::View).is_empty());
        let all = access(vec![row(None, None, Screen::Videos, false, false, false)]);
        assert_eq!(
            all.calendars(Screen::Videos, Permission::View),
            Calendars::All
        );
        assert!(all
            .calendars(Screen::Videos, Permission::View)
            .contains(CAL_B));
    }

    #[test]
    fn restricting_to_calendars_binds_the_ids() {
        let mut qb = sqlx::QueryBuilder::new("");
        Calendars::All.restrict("v.calendar_id", &mut qb);
        assert_eq!(qb.into_string(), "");
        let mut qb = sqlx::QueryBuilder::new("");
        Calendars::Only(vec![CAL_A]).restrict("v.calendar_id", &mut qb);
        assert_eq!(qb.into_string(), " AND v.calendar_id = ANY($1)");
    }

    #[test]
    fn reach_adds_channel_rows_to_whole_calendars() {
        let a = access(vec![
            row(Some(CAL_A), None, Screen::Publications, false, false, false),
            row(
                Some(CAL_B),
                Some(CH_2),
                Screen::Publications,
                false,
                true,
                false,
            ),
        ]);
        let view = a.reach(Screen::Publications, Permission::View);
        assert_eq!(view.calendars, Calendars::Only(vec![CAL_A]));
        assert_eq!(view.channels, vec![CH_2]);
        assert!(view.covers(CAL_A, CH_1));
        assert!(view.covers(CAL_B, CH_2));
        assert!(!view.covers(CAL_B, CH_1));
        let modify = a.reach(Screen::Publications, Permission::Modify);
        assert!(modify.calendars.is_empty());
        assert!(modify.covers(CAL_B, CH_2));
        assert!(a.reach(Screen::Publications, Permission::Delete).is_empty());
        let mut qb = sqlx::QueryBuilder::new("");
        view.restrict("p.calendar_id", "p.channel_id", &mut qb);
        assert_eq!(
            qb.into_string(),
            " AND (p.calendar_id = ANY($1) OR p.channel_id = ANY($2))"
        );
    }

    #[test]
    fn screen_codes_are_unique() {
        let mut codes: Vec<_> = Screen::ALL.iter().map(|s| s.code()).collect();
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), Screen::ALL.len());
    }
}
