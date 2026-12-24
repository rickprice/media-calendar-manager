//! The admin screens, built on the CRUD toolkit: users, groups, roles, grants, calendars,
//! channels, calendar and channel grants, auditor calendars, and the Activity page for the
//! audit log. Everything here but Activity needs a current admin.

pub mod activity;
pub mod auditor_calendars;
pub mod calendar_grants;
pub mod calendars;
pub mod channels;
pub mod file_folders;
pub mod google_calendars;
pub mod grants;
pub mod groups;
pub mod roles;
pub mod settings;
pub mod users;

use axum::Router;

use crate::{
    crud::{self, form::Choice},
    AppState,
};

pub fn router() -> Router<AppState> {
    Router::new()
        .merge(crud::resource_routes::<users::Users>())
        .merge(users::routes())
        .merge(crud::resource_routes::<groups::Groups>())
        .merge(groups::routes())
        .merge(crud::resource_routes::<roles::Roles>())
        .merge(roles::routes())
        .merge(crud::resource_routes::<grants::Grants>())
        .merge(crud::resource_routes::<calendars::Calendars>())
        .merge(crud::resource_routes::<channels::Channels>())
        .merge(crud::resource_routes::<calendar_grants::CalendarGrants>())
        .merge(crud::resource_routes::<calendar_grants::ChannelGrants>())
        .merge(crud::resource_routes::<auditor_calendars::AuditorCalendars>())
        .merge(crud::resource_routes::<file_folders::FileFolders>())
        .merge(crud::resource_routes::<google_calendars::GoogleCalendars>())
        .merge(crud::resource_routes::<google_calendars::GoogleRoutes>())
        .merge(settings::routes())
        .merge(crate::upgrade::routes())
        .merge(crud::list_routes::<activity::Activity>())
        .merge(crud::preview_routes())
}

/// Postgres's format for a `datetime-local` input, used when loading a form.
pub const INPUT_TIME: &str = "YYYY-MM-DD\"T\"HH24:MI";
/// Postgres's format for showing a time on a page.
pub const SHOW_TIME: &str = "YYYY-MM-DD HH24:MI";

fn choice(value: impl ToString, label: impl Into<String>) -> Choice {
    Choice {
        value: value.to_string(),
        label: label.into(),
    }
}
