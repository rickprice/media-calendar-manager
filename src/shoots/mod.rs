//! Shoots: appointments under a video (a shoot, a studio slot, an interview), the rooms and
//! people they book, the needs each shoot has, and the talent booked on it with their signed
//! talent releases. Plus the company-wide lists they draw on: rooms and studios, crews, vendors
//! and talent, and each person's own page, My appointments.
//!
//! Appointments, bookings and needs belong to their video's calendar and need the Appointments
//! or Shoot needs screen there; talent releases need the Releases screen there, like
//! clearances. Rooms, crews, vendors and talent are company-wide screens. Nobody can be booked
//! twice at once, nor a room: the database refuses it (exclusion constraints on the copies of
//! each appointment's time that every booking carries).

pub mod appointments;
pub mod bookings;
pub mod company;
pub mod footage;
pub mod mine;
pub mod needs;
pub mod releases;

use axum::Router;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{
    access::{Access, Calendars, Permission, Scope, Screen},
    crud::{self, form::Choice},
    planning::{choice, on},
    AppState,
};

pub fn router() -> Router<AppState> {
    Router::new()
        .merge(crud::resource_routes::<appointments::Appointments>())
        .merge(appointments::routes())
        .merge(footage::routes())
        .merge(crud::resource_routes::<bookings::AppointmentPeople>())
        .merge(crud::resource_routes::<bookings::AppointmentResources>())
        .merge(crud::resource_routes::<bookings::TalentBookings>())
        .merge(crud::resource_routes::<needs::ShootNeeds>())
        .merge(needs::routes())
        .merge(crud::resource_routes::<releases::TalentReleases>())
        .merge(crud::resource_routes::<releases::LocationReleases>())
        .merge(releases::routes())
        .merge(crud::resource_routes::<company::Rooms>())
        .merge(crud::resource_routes::<company::Crews>())
        .merge(crud::resource_routes::<company::CrewMembers>())
        .merge(crud::resource_routes::<company::Vendors>())
        .merge(crud::resource_routes::<company::Talent>())
        .merge(crud::resource_routes::<company::Locations>())
        .merge(mine::routes())
}

/// May the person use `screen`, a company-wide one, for `permission`?
pub fn company(access: &Access, screen: Screen, permission: Permission) -> bool {
    access.allows(screen, permission, Scope::Company)
}

/// The calendar a live appointment is on (its video, series and calendar live too).
pub async fn appointment_scope(
    conn: &mut PgConnection,
    appointment_id: Option<Uuid>,
) -> Result<Option<Scope>, sqlx::Error> {
    let Some(appointment_id) = appointment_id else {
        return Ok(None);
    };
    let video = sqlx::query_scalar!(
        "SELECT video_id FROM appointments WHERE pkid = $1 AND archived_at IS NULL",
        appointment_id
    )
    .fetch_optional(&mut *conn)
    .await?;
    crate::planning::video_scope(conn, video).await
}

/// The live appointments of live videos on `calendars`, labelled by calendar, video, name and
/// start date (UTC, since a choice list has no viewer's zone).
pub async fn appointment_choices(
    conn: &mut PgConnection,
    calendars: &Calendars,
) -> Result<Vec<Choice>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT a.pkid, a.calendar_id,
                  c.name || ': ' || v.working_title || ', ' || a.name || ' ('
                    || to_char(a.starts_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') || ' UTC)' AS "label!"
             FROM appointments a
             JOIN videos v ON v.pkid = a.video_id AND v.archived_at IS NULL
             JOIN series s ON s.pkid = v.series_id AND s.archived_at IS NULL
             JOIN calendars c ON c.pkid = a.calendar_id AND c.archived_at IS NULL
            WHERE a.archived_at IS NULL
            ORDER BY lower(c.name), a.starts_at, lower(a.name)"#
    )
    .fetch_all(conn)
    .await?;
    Ok(on(
        calendars,
        rows.into_iter()
            .map(|r| (r.pkid, r.calendar_id, r.label))
            .collect(),
    ))
}

/// People who work here right now, by name: the only ones who can be booked or put on a crew.
pub async fn people_choices(conn: &mut PgConnection) -> Result<Vec<Choice>, sqlx::Error> {
    Ok(sqlx::query!(
        "SELECT pkid, display_name FROM users WHERE employment @> now()
          ORDER BY lower(display_name), login_name"
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|u| choice(u.pkid, u.display_name))
    .collect())
}
